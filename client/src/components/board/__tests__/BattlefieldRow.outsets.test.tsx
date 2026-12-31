import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import type { GroupedPermanent } from "../../../viewmodel/battlefieldProps.ts";
import { BattlefieldRow } from "../BattlefieldRow.tsx";
import { fanRoom } from "../heldOutsets.ts";

// Isolate the row's decoration measurement from the card's independent effects.
vi.mock("../GroupedPermanent.tsx", () => ({
  GroupedPermanentDisplay: ({ group }: { group: GroupedPermanent }) => (
    <div data-permanent-card={group.ids[0]} data-object-id={group.ids[0]}>
      <span className="absolute">2/2</span>
      <button type="button">Inspect {group.name}</button>
    </div>
  ),
}));

const preferences = usePreferencesStore.getState();
const stored = localStorage.getItem("phase-preferences");
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  act(() => usePreferencesStore.setState(preferences, true));
  if (stored === null) localStorage.removeItem("phase-preferences");
  else localStorage.setItem("phase-preferences", stored);
});

describe("creature row outset scheduling", () => {
  it.each([200, 400])("coalesces %i creatures' event bursts into one measurement per row and frame", (count) => {
    const resizeObservers: TestResizeObserver[] = [];
    class TestResizeObserver {
      readonly targets = new Set<Element>();
      constructor(readonly callback: ResizeObserverCallback) { resizeObservers.push(this); }
      observe(target: Element) { this.targets.add(target); }
      unobserve(target: Element) { this.targets.delete(target); }
      disconnect() { this.targets.clear(); }
    }
    const mutationObservers: TestMutationObserver[] = [];
    class TestMutationObserver {
      target: Node | null = null;
      constructor(readonly callback: MutationCallback) { mutationObservers.push(this); }
      observe(target: Node) { this.target = target; }
      disconnect() { this.target = null; }
      takeRecords() { return []; }
    }
    vi.stubGlobal("ResizeObserver", TestResizeObserver);
    vi.stubGlobal("MutationObserver", TestMutationObserver);
    const frames = new Map<number, FrameRequestCallback>();
    let nextFrame = 0;
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
      frames.set(++nextFrame, callback);
      return nextFrame;
    });
    vi.stubGlobal("cancelAnimationFrame", (id: number) => { frames.delete(id); });
    const rect = new DOMRect(0, 0, 20000, 10000);
    const reads = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(rect);
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(rect.height);
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(rect.width);
    usePreferencesStore.setState({ battlefieldCardDisplay: "full_card", tapRotation: "mtga", cardSize: "medium" });
    const groups: GroupedPermanent[] = Array.from({ length: count }, (_, index) => ({
      ids: [index + 1], count: 1, name: `Layout-only non-card ${index + 1}`,
      representative: {} as GroupedPermanent["representative"], isUnboundedPile: false,
    }));
    const { container, unmount } = render(<>
      {[groups.slice(0, count / 2), groups.slice(count / 2)].map((row, index) => (
        <div key={index} data-fit-lane><BattlefieldRow groups={row} rowType="creatures" fitted /></div>
      ))}
    </>);
    const lanes = Array.from(container.querySelectorAll<HTMLElement>("[data-fit-lane]"));
    const queries = lanes.map(lane => vi.spyOn(lane, "querySelectorAll"));
    const flush = () => act(() => {
      const pending = Array.from(frames.values());
      frames.clear();
      for (const callback of pending) callback(16);
    });
    reads.mockClear();
    flush();
    // One face plus the face/badge/button decoration union: four rect reads each.
    expect(reads).toHaveBeenCalledTimes(count * 4);
    const outsetObservers = resizeObservers.filter(observer =>
      Array.from(observer.targets).some(target => target.hasAttribute("data-row-unit")));
    expect(outsetObservers).toHaveLength(2);
    expect(outsetObservers.reduce((total, observer) => total + observer.targets.size, 0)).toBe(count * 3);
    expect(mutationObservers.filter(observer => lanes.includes(observer.target as HTMLElement))).toHaveLength(2);
    const measurePasses = () => queries.map(query => query.mock.calls.filter(([selector]) => selector === "[data-row-unit]").length);
    expect(measurePasses()).toEqual([1, 1]);
    reads.mockClear();
    act(() => {
      for (let event = 0; event < 10; event++) {
        for (const lane of lanes) {
          fireEvent.pointerOut(lane);
          fireEvent.transitionEnd(lane);
          fireEvent.focusOut(lane);
        }
        for (const observer of outsetObservers) observer.callback([], observer as unknown as ResizeObserver);
        for (const observer of mutationObservers) {
          if (lanes.includes(observer.target as HTMLElement)) observer.callback([], observer as unknown as MutationObserver);
        }
      }
    });
    expect(reads).not.toHaveBeenCalled();
    expect(measurePasses()).toEqual([1, 1]);
    flush();
    expect(measurePasses()).toEqual([2, 2]);
    expect(reads).toHaveBeenCalledTimes(count * 4);
    fireEvent.pointerOut(lanes[0]);
    expect(frames.size).toBeGreaterThan(0);
    unmount();
    reads.mockClear();
    flush();
    expect(reads).not.toHaveBeenCalled();
    expect(outsetObservers.every(observer => observer.targets.size === 0)).toBe(true);
  });

  it("counts each card's fan reserve at its decoration scale", () => {
    const scaled = document.createElement("div");
    scaled.dataset.fanReserve = "50";
    const plain = document.createElement("div");
    plain.dataset.fanReserve = "20";
    const real = window.getComputedStyle.bind(window);
    vi.spyOn(window, "getComputedStyle").mockImplementation((element, pseudo) => {
      const style = real(element, pseudo);
      return new Proxy(style, {
        get: (target, key) => key === "getPropertyValue"
          ? (name: string) => name === "--deco-scale" ? (element === scaled ? "0.5" : "1") : target.getPropertyValue(name)
          : Reflect.get(target, key, target),
      });
    });
    // 50px at scale 0.5 gives 25px, plus 20px at scale 1 gives 45px; the old raw sum was 70px.
    expect(fanRoom([scaled, plain])).toBe(45);
  });
});
