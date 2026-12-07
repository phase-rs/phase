import { act, cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { BattlefieldRow } from "../BattlefieldRow.tsx";
import { fitBattlefieldLines, getStackCardSize } from "../boardSizing.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { buildPlayerBattlefieldView } from "../../../viewmodel/gameStateView.ts";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
}));

const observers: MeasuredResizeObserver[] = [];
class MeasuredResizeObserver implements ResizeObserver {
  readonly targets = new Set<Element>();
  constructor(readonly callback: ResizeObserverCallback) { observers.push(this); }
  observe(target: Element) { this.targets.add(target); }
  unobserve(target: Element) { this.targets.delete(target); }
  disconnect() { this.targets.clear(); }
  deliver(target: Element, width = 1200, height = 600) {
    this.callback([{
      target, contentRect: new DOMRect(0, 0, width, height),
      borderBoxSize: [], contentBoxSize: [], devicePixelContentBoxSize: [],
    }], this);
  }
}
const game = useGameStore.getState();
const preferences = usePreferencesStore.getState();
const stored = localStorage.getItem("phase-preferences");
const width = Object.getOwnPropertyDescriptor(window, "innerWidth");
const height = Object.getOwnPropertyDescriptor(window, "innerHeight");

function size(w: number, h: number) {
  Object.defineProperty(window, "innerWidth", { configurable: true, value: w });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: h });
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  observers.length = 0;
  act(() => { useGameStore.setState(game, true); usePreferencesStore.setState(preferences, true); });
  if (width) Object.defineProperty(window, "innerWidth", width);
  else Reflect.deleteProperty(window, "innerWidth");
  if (height) Object.defineProperty(window, "innerHeight", height);
  else Reflect.deleteProperty(window, "innerHeight");
  if (stored === null) localStorage.removeItem("phase-preferences");
  else localStorage.setItem("phase-preferences", stored);
});

// Layout probes, not rules scenarios. The only mocked input is browser sizing.
describe("BattlefieldRow responsive ceiling", () => {
  it.each([false, true])("grows the existing row without changing its split=%s floor", (splitOverview) => {
    vi.stubGlobal("ResizeObserver", MeasuredResizeObserver);
    size(1920, 1080);
    vi.spyOn(document, "hidden", "get").mockReturnValue(false);
    const bear = gameObjectFactory.creature(2, 2).named("Grizzly Bears").onBattlefield().ownedBy(0).withId(101).build();
    const state = gameStateFactory.withPlayers(0, 1).withObjects(bear).priority(0).build();
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
    usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
    const groups = buildPlayerBattlefieldView(state, 0, false).creatures;
    const { container } = render(<div><BattlefieldRow groups={groups} rowType="creatures" splitOverview={splitOverview} /></div>);
    const row = container.querySelector<HTMLElement>("div > div > div");
    expect(row).not.toBeNull();
    expect(container.querySelector('[data-object-id="101"]')).not.toBeNull();
    const target = row!.parentElement!;
    const observer = observers.find((candidate) => candidate.targets.has(target));
    expect(observer).toBeDefined();
    act(() => observer!.deliver(target));
    expect(row!.style.getPropertyValue("--card-h")).toBe("150px");
    act(() => { size(2560, 1440); window.dispatchEvent(new Event("resize")); });
    expect(row!.style.getPropertyValue("--card-h")).toBe("200px");
    act(() => { size(3840, 2160); document.dispatchEvent(new Event("visibilitychange")); });
    expect(row!.style.getPropertyValue("--card-h")).toBe("300px");
    for (const cardSize of ["small", "medium", "large"] as const) {
      act(() => usePreferencesStore.setState({ cardSize }));
      expect(row!.style.getPropertyValue("--card-h")).toBe("300px");
    }
    act(() => { size(844, 390); window.dispatchEvent(new Event("resize")); });
    expect(row!.style.getPropertyValue("--card-h")).toBe("90px");
  });
});

describe("creature row attack room", () => {
  // A 116px lane with the 52px gutter facing the middle of the table. A split
  // pane's lane has no gutter, as `PlayerArea` lays it out.
  function renderRow({ opponent = false, splitOverview = false, laneHeight = 116 } = {}) {
    vi.stubGlobal("ResizeObserver", MeasuredResizeObserver);
    size(1440, 900);
    const bear = gameObjectFactory.creature(2, 2).named("Grizzly Bears").onBattlefield().ownedBy(0).withId(101).build();
    const state = gameStateFactory.withPlayers(0, 1).withObjects(bear).priority(0).build();
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", tapRotation: "mtga" });
    const groups = buildPlayerBattlefieldView(state, 0, false).creatures;
    const { container } = render(
      <div style={splitOverview ? undefined : opponent ? { paddingBottom: 52 } : { paddingTop: 52 }}>
        <BattlefieldRow groups={groups} rowType="creatures" opponentCards={opponent} splitOverview={splitOverview} />
      </div>,
    );
    const lane = container.firstElementChild as HTMLElement;
    const row = lane.firstElementChild as HTMLElement;
    act(() => observers.find((candidate) => candidate.targets.has(lane))!.deliver(lane, 1200, laneHeight));
    // The row's only child holds the one creature and carries its padding.
    const unit = row.firstElementChild as HTMLElement;
    return { row, unit, cardH: parseFloat(row.style.getPropertyValue("--card-h")) };
  }

  it.each([false, true])("fits a card's turned box and attack step inside the lane (opponent=%s)", (opponent) => {
    const { row, unit, cardH } = renderRow({ opponent });
    // 168px of lane and gutter, less the 30px step, over a 17 degree turned 4:3 face.
    expect(cardH).toBeCloseTo(102.4, 0);
    const step = opponent ? unit.style.paddingBottom : unit.style.paddingTop;
    const rest = opponent ? unit.style.paddingTop : unit.style.paddingBottom;
    expect(parseFloat(step) - parseFloat(rest)).toBeCloseTo(30, 1);
    expect(parseFloat(opponent ? row.style.marginBottom : row.style.marginTop)).toBeCloseTo(-52, 0);
  });

  it("gives the room back where the lane cannot afford it", () => {
    // 16px inside the gutter: even the smallest face would not fit with its attack room.
    const { row, unit, cardH } = renderRow({ laneHeight: 16 });
    expect(cardH).toBe(80);
    expect(unit.style.paddingTop).toBe("");
    expect(row.style.marginTop).toBe("-52px");
  });

  it("leaves a split pane's row as it was", () => {
    const { unit, cardH } = renderRow({ splitOverview: true });
    expect(cardH).toBe(116);
    expect(unit.style.paddingTop).toBe("");
  });
});

describe("fitBattlefieldLines", () => {
  it("breaks before two tall groups instead of averaging them across two lines", () => {
    const items = [0.25, 1, 1].map((heightFactor) => ({
      heightFactor, widthFactor: 1, extraHeight: 0, extraWidth: 0,
    }));
    expect(fitBattlefieldLines(items, 168, 112, 80, 80, 8, 12))
      .toEqual({ height: 80, paintedHeight: 112, ends: [1, 3] });
  });

  it("returns nothing when even the floor does not fit", () => {
    const pile = [{ widthFactor: 1, heightFactor: 1, extraWidth: 20, extraHeight: 8 }];
    expect(fitBattlefieldLines(pile, 50, 100, 80, 40, 8, 12)).toBeNull();
  });
});

describe("stack reference face", () => {
  it("scales after rounding the shipped face, including fractional viewport scales", () => {
    expect(getStackCardSize(1)).toMatchObject({ width: 240, height: 335 });
    expect(getStackCardSize(2)).toMatchObject({ width: 204, height: 285 });
    expect(getStackCardSize(1, 2080 / 1080)).toMatchObject({ width: 462, height: 645 });
    expect(getStackCardSize(1, 2)).toMatchObject({ width: 480, height: 670 });
  });
});
