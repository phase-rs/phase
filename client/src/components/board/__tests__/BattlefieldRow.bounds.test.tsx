import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { BattlefieldRow } from "../BattlefieldRow.tsx";
import { getStackCardSize } from "../boardSizing.ts";
import { tapRestOverhangCss } from "../tapGeometry.ts";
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

const creature = (name: string, id: number, power = 2, toughness = 2) =>
  gameObjectFactory.creature(power, toughness).named(name).onBattlefield().ownedBy(0).withId(id);

/** The card height an art-crop creature row `width` wide solves for these permanents; `expand` opens that pile first. */
function rowCardHeight(objects: ReturnType<typeof creature>[], width: number, expand?: string): number {
  vi.stubGlobal("ResizeObserver", MeasuredResizeObserver);
  size(1920, 1080);
  const built = objects.map((object) => object.build());
  const state = gameStateFactory.withPlayers(0, 1).withObjects(...built).priority(0).build();
  useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
  usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", tapRotation: "mtga" });
  const groups = buildPlayerBattlefieldView(state, 0, false).creatures;
  const { container, getByRole } = render(<div><BattlefieldRow groups={groups} rowType="creatures" /></div>);
  if (expand) fireEvent.click(getByRole("button", { name: new RegExp(`^Expand ${expand}`) }));
  const row = container.querySelector<HTMLElement>("[data-battlefield-row]")!;
  const observer = observers.find((candidate) => candidate.targets.has(row.parentElement!))!;
  act(() => observer.deliver(row.parentElement!, width));
  expect(row.querySelectorAll("[data-permanent-card]").length).toBeGreaterThan(0);
  const height = parseFloat(row.style.getPropertyValue("--card-h"));
  cleanup();
  observers.length = 0;
  return height;
}

const singles = () => [creature("Savannah Lions", 101, 2, 1), creature("Grizzly Bears", 102), creature("Isamaru, Hound of Konda", 103)];
const elves = (count: number) => Array.from({ length: count }, (_, i) => creature("Llanowar Elves", 201 + i, 1, 1).tapped());
// Art crop at 8 degrees: each tapped face adds 0.0631 of its height and 1px on each side; a staggered pile adds 20px per extra card.
// The 8px gaps close to 2px before any card shrinks, and tapping never makes a card larger than the untapped row draws it.
const solved = (width: number, slots: number, gaps: number, faces: number, scaled = faces, stagger = 0) =>
  Math.min(
    (width - gaps * 2 - stagger - 2 * faces) / (slots * (4 / 3) + 2 * scaled * 0.0631),
    (width - gaps * 8 - stagger) / (slots * (4 / 3)),
  );

describe("BattlefieldRow tilt room", () => {
  it("keeps room for one tilted face in a staggered tapped pile", () => {
    const height = rowCardHeight([...singles(), ...elves(3)], 558);
    expect(height).toBeCloseTo(solved(558, 4, 3, 1, 1, 40), 1);
    // One face's room fits in the gaps: the untapped size.
    expect(height).toBeCloseTo(92.6, 1);
  });

  it("keeps room for one tilted face in a collapsed tapped pile, however many it holds", () => {
    for (const count of [5, 20]) expect(rowCardHeight([...singles(), ...elves(count)], 780)).toBeCloseTo(solved(780, 4, 3, 1), 1);
  });

  it("keeps room for every face of an expanded tapped pile", () => {
    // The open pile keeps its own two 4px gaps; the row's three gaps close to 2px. Half a pixel is kept so the pile cannot wrap.
    expect(rowCardHeight([...singles(), ...elves(3)], 900, "Llanowar Elves")).toBeCloseTo((900 - 3 * 2 - 2 * 4 - 0.5 - 2 * 3) / (6 * (4 / 3) + 2 * 3 * 0.0631), 1);
  });

  it("keeps an expanded pile's own gaps in a wrapped grid", () => {
    // Eight faces at 300px wrap into four lines of two; the open pile's gap in such a line stays 4px when the row's close.
    expect(rowCardHeight([...singles(), ...elves(5)], 300, "Llanowar Elves")).toBeCloseTo((300 - 2 * 2 - 4) / (2 * (4 / 3) + 2 * 2 * 0.0631), 1);
  });

  it("charges no tilt room to an untapped melded card beside a tapped one", () => {
    // Brisela renders 1.4 cards wide and is not tapped; the tapped Grizzly Bears pays for its own face only.
    const brisela = creature("Brisela, Voice of Nightmares", 301, 9, 10).melded([302, 303]);
    expect(rowCardHeight([brisela, creature("Grizzly Bears", 102).tapped()], 400)).toBeCloseTo(solved(400, 2.4, 1, 1), 1);
  });
});

describe("BattlefieldRow tap gaps", () => {
  it("closes the gaps before it shrinks any card", () => {
    // 4 faces, 3 gaps: one tilt takes about 16px of the 18px the gaps can give, two do not fit.
    const untapped = (600 - 24) / (4 * (4 / 3));
    expect(rowCardHeight([...singles(), creature("Elvish Mystic", 104).tapped()], 600)).toBeCloseTo(untapped, 1);
    const two = rowCardHeight([...singles().slice(0, 2), creature("Elvish Mystic", 104).tapped(), creature("Birds of Paradise", 105, 0, 1).tapped()], 600);
    expect(two).toBeLessThan(untapped);
  });
});

describe("BattlefieldRow fixed grid that wraps", () => {
  // Ten faces 100px wide wrap five to a line, 111.46px with a tilt's room. Five tapped are 557.3px and four gaps: 8px fit 600px, 6.79px fit
  // 585px, and at 560px not even 2px do. With one tapped the line has room for its 8px gaps.
  it.each([[600, "all", ""], [585, "all", "6.79px"], [560, "all", "2px"], [560, "one", ""]])("closes its gaps for a tap only by what keeps every card on its line, at %ipx with %s tapped", (width, tapped, gap) => {
    size(1920, 1080);
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(100);
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(75);
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(width);
    const names = ["Savannah Lions", "Grizzly Bears", "Isamaru, Hound of Konda", "Elvish Mystic", "Birds of Paradise", "Llanowar Elves", "Serra Angel", "Hill Giant", "Runeclaw Bear"];
    const built = [...names.map((name, i) => (tapped === "all" ? creature(name, 101 + i).tapped() : creature(name, 101 + i)).build()), creature("Gray Ogre", 120).tapped().build()];
    const state = gameStateFactory.withPlayers(0, 1).withObjects(...built).priority(0).build();
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", tapRotation: "mtga" });
    const { container } = render(<div><BattlefieldRow groups={buildPlayerBattlefieldView(state, 0, false).creatures} rowType="creatures" fixedSize /></div>);
    const row = container.querySelector<HTMLElement>("[data-battlefield-row]")!;
    expect(row.querySelectorAll("[data-permanent-card]")).toHaveLength(10);
    expect(row.style.columnGap).toBe(gap);
  });
});

describe("BattlefieldRow fixed grid that wraps beside an open pile", () => {
  // Eight pieces: six cards, an open tapped pile of three (it wraps as one piece) and a tapped card, 100px faces. At 600px the first line
  // holds five cards and the second the rest whether or not each keeps its tilt's room; at 560px only with the gaps closed, and at 260px
  // the pile wraps inside itself.
  it.each([[600, ""], [560, "2.82px"], [260, "2px"]])("closes its gaps for a tap only when keeping the room would move a piece, at %ipx", (width, gap) => {
    size(1920, 1080);
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(100);
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(75);
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(width);
    const names = ["Savannah Lions", "Grizzly Bears", "Isamaru, Hound of Konda", "Serra Angel", "Hill Giant", "Runeclaw Bear"];
    const built = [...names.map((name, i) => creature(name, 101 + i).build()), ...elves(3).map((elf) => elf.build()), creature("Gray Ogre", 120).tapped().build()];
    const state = gameStateFactory.withPlayers(0, 1).withObjects(...built).priority(0).build();
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", tapRotation: "mtga" });
    const { container, getByRole } = render(<div><BattlefieldRow groups={buildPlayerBattlefieldView(state, 0, false).creatures} rowType="creatures" fixedSize /></div>);
    fireEvent.click(getByRole("button", { name: /^Expand Llanowar Elves/ }));
    const row = container.querySelector<HTMLElement>("[data-battlefield-row]")!;
    expect(row.querySelectorAll("[data-permanent-card]")).toHaveLength(10);
    expect(row.style.columnGap).toBe(gap);
  });
});

describe("BattlefieldRow fixed grid with an open pile that just fits its line", () => {
  // Four faces of 100px and three 4px gaps are 412px. With every tilt's room they are past 420px, and the pile would wrap inside itself,
  // though each piece keeps its line: the six other cards stand three to a line either way.
  it("keeps the pile on one line when a separate card taps", () => {
    size(1920, 1080);
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(100);
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(75);
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(420);
    const names = ["Savannah Lions", "Grizzly Bears", "Isamaru, Hound of Konda", "Serra Angel", "Hill Giant"];
    const built = [...[201, 202, 203, 204].map((id) => creature("Llanowar Elves", id, 1, 1).build()), ...names.map((name, i) => creature(name, 101 + i).build()), creature("Gray Ogre", 120).tapped().build()];
    const state = gameStateFactory.withPlayers(0, 1).withObjects(...built).priority(0).build();
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", tapRotation: "mtga" });
    const { container, getByRole } = render(<div><BattlefieldRow groups={buildPlayerBattlefieldView(state, 0, false).creatures} rowType="creatures" fixedSize /></div>);
    fireEvent.click(getByRole("button", { name: /^Expand Llanowar Elves/ }));
    const reserved = Array.from(container.querySelectorAll<HTMLElement>("[data-permanent-card]")).filter((card) => card.style.marginInline !== "" || card.style.marginLeft !== "");
    // Only the tapped card takes its tilt's room.
    expect(reserved.map((card) => card.dataset.permanentCard)).toEqual(["120"]);
  });

  it("finds a gap between whole pixels when only that keeps every piece on its line", () => {
    // A pile of four and a tapped card take the first line (at most 7.53px apart), then four cards to a line: at 7px or less a fifth
    // card would move up. The second pile keeps its line.
    size(1920, 1080);
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(89.59);
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(67.2);
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(478.46);
    const pile = (name: string, from: number) => [0, 1, 2, 3].map((i) => creature(name, from + i).build());
    const singles = ["Savannah Lions", "Grizzly Bears", "Serra Angel", "Hill Giant", "Runeclaw Bear", "Isamaru, Hound of Konda", "Gray Ogre", "Birds of Paradise", "Goblin Guide", "Mother of Runes"];
    const built = [...pile("Llanowar Elves", 201), creature("Elvish Mystic", 300).tapped().build(), ...singles.map((name, i) => creature(name, 301 + i).build()), ...pile("Noble Hierarch", 401)];
    const state = gameStateFactory.withPlayers(0, 1).withObjects(...built).priority(0).build();
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", tapRotation: "mtga" });
    const first = (group: { ids: number[] }) => Math.min(...group.ids);
    const groups = [...buildPlayerBattlefieldView(state, 0, false).creatures].sort((a, b) => first(a) - first(b));
    const { container, getByRole } = render(<div><BattlefieldRow groups={groups} rowType="creatures" fixedSize /></div>);
    fireEvent.click(getByRole("button", { name: /^Expand Llanowar Elves/ }));
    fireEvent.click(getByRole("button", { name: /^Expand Noble Hierarch/ }));
    const gap = parseFloat(container.querySelector<HTMLElement>("[data-battlefield-row]")!.style.columnGap);
    expect(gap).toBeGreaterThan(7);
    expect(gap).toBeLessThan(8);
  });

  it("counts the gaps at the size the page's text makes them", () => {
    // At a 20px root the pile's gaps are 5px: with every tilt's room its four cards take 460.8px, past the 459.5px there are; at 4px
    // they would fit. Each piece keeps its line either way: a pile, three cards, a pile, three cards.
    document.documentElement.style.fontSize = "20px";
    size(1920, 1080);
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(100);
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(75);
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(460);
    const pile = (name: string, from: number) => [0, 1, 2, 3].map((i) => creature(name, from + i).build());
    const built = [
      ...pile("Llanowar Elves", 201), ...["Savannah Lions", "Grizzly Bears", "Serra Angel"].map((name, i) => creature(name, 301 + i).build()),
      ...pile("Elvish Mystic", 401), ...["Hill Giant", "Runeclaw Bear"].map((name, i) => creature(name, 501 + i).build()), creature("Gray Ogre", 520).tapped().build(),
    ];
    const state = gameStateFactory.withPlayers(0, 1).withObjects(...built).priority(0).build();
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", tapRotation: "mtga" });
    const first = (group: { ids: number[] }) => Math.min(...group.ids);
    const groups = [...buildPlayerBattlefieldView(state, 0, false).creatures].sort((a, b) => first(a) - first(b));
    const { container, getByRole } = render(<div><BattlefieldRow groups={groups} rowType="creatures" fixedSize /></div>);
    fireEvent.click(getByRole("button", { name: /^Expand Llanowar Elves/ }));
    fireEvent.click(getByRole("button", { name: /^Expand Elvish Mystic/ }));
    const reserved = Array.from(container.querySelectorAll<HTMLElement>("[data-permanent-card]")).filter((card) => card.style.marginInline !== "");
    document.documentElement.style.fontSize = "";
    expect(reserved.map((card) => card.dataset.permanentCard)).toEqual(["520"]);
  });
});

describe("BattlefieldRow fixed grid with an open pile", () => {
  it("keeps the cards on a single line where they are when a card beside an open pile taps and every tilt fits", () => {
    size(1920, 1080);
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(100);
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(75);
    // Nine faces of 111.46px with their tilt room, six 8px gaps and the pile's two of 4px: 1059px. Eight gaps of 8px would be 1067px.
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(1063);
    const names = ["Savannah Lions", "Grizzly Bears", "Isamaru, Hound of Konda", "Serra Angel", "Hill Giant"];
    const built = [...names.map((name, i) => creature(name, 101 + i).build()), creature("Gray Ogre", 120).build(), ...elves(3).map((elf) => elf.build())];
    const state = gameStateFactory.withPlayers(0, 1).withObjects(...built).priority(0).build();
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", tapRotation: "mtga" });
    const row_ = (from: typeof state) => <div><BattlefieldRow groups={buildPlayerBattlefieldView(from, 0, false).creatures} rowType="creatures" fixedSize /></div>;
    const { container, getByRole, rerender } = render(row_(state));
    fireEvent.click(getByRole("button", { name: /^Expand Llanowar Elves/ }));
    const row = container.querySelector<HTMLElement>("[data-battlefield-row]")!;
    expect(row.querySelectorAll("[data-permanent-card]")).toHaveLength(9);
    expect(row.style.columnGap).toBe("");
    const tapped = { ...state, objects: { ...state.objects, 120: { ...state.objects[120], tapped: true } } };
    act(() => useGameStore.setState({ gameState: tapped }));
    rerender(row_(tapped));
    expect(row.querySelector('[data-permanent-card="120"]')).not.toBeNull();
    expect(row.style.columnGap, "no gap closed, so no card moved").toBe("");
  });
});

describe("BattlefieldRow quarter-turn room beside an untapped meld", () => {
  it("draws the room of the tapped card, which is what the size solve budgets", () => {
    vi.stubGlobal("ResizeObserver", MeasuredResizeObserver);
    size(1920, 1080);
    const built = [creature("Brisela, Voice of Nightmares", 301, 9, 10).melded([302, 303]).build(), creature("Grizzly Bears", 102).tapped().build()];
    const state = gameStateFactory.withPlayers(0, 1).withObjects(...built).priority(0).build();
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop", tapRotation: "classic" });
    const { container } = render(<div><BattlefieldRow groups={buildPlayerBattlefieldView(state, 0, false).creatures} rowType="creatures" /></div>);
    const row = container.querySelector<HTMLElement>("[data-battlefield-row]")!;
    const expected = document.createElement("div");
    expected.style.paddingBlock = tapRestOverhangCss("--art-crop", 90, 1).block;
    expect(row.style.paddingBlock).toBe(expected.style.paddingBlock);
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

describe("BattlefieldRow beside the rail", () => {
  // At this box two lines of 37px cards fit; the one-line small size must still hold the row's gap.
  it.each([["uniform", false, 126, 86], ["with a melded creature", true, 126, 100]])("sizes a single line of small cards to fit with the gaps it is drawn with: %s", (_, meld, width, height) => {
    vi.stubGlobal("ResizeObserver", MeasuredResizeObserver);
    size(568, 320);
    const first = meld ? creature("Brisela, Voice of Nightmares", 101, 9, 10).melded([104, 105]) : creature("Grizzly Bears", 101);
    const built = [first, creature("Elvish Mystic", 102, 1, 1), creature("Hill Giant", 103, 3, 3)]
      .map((object) => object.build());
    const state = gameStateFactory.withPlayers(0, 1).withObjects(...built).priority(0).build();
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop" });
    const groups = buildPlayerBattlefieldView(state, 0, false).creatures;
    const { container } = render(<div data-rail-padded=""><div><BattlefieldRow groups={groups} rowType="creatures" /></div></div>);
    const row = container.querySelector<HTMLElement>("[data-battlefield-row]")!;
    const observer = observers.find((candidate) => candidate.targets.has(row.parentElement!))!;
    act(() => observer.deliver(row.parentElement!, width, height));
    // With the melded card counted no size between the floor and a target holds one line: the row
    // keeps the 44px floor and scrolls.
    if (meld) {
      expect(row.hasAttribute("data-rail-targets")).toBe(false);
      expect(parseFloat(row.style.getPropertyValue("--card-h"))).toBeGreaterThanOrEqual(44);
      // At the floor the faces wrap to more lines than the band holds, so they stay inside it.
      expect([row.style.overflowY, row.style.maxHeight]).toEqual(["auto", `${height}px`]);
      return;
    }
    expect(row.hasAttribute("data-rail-targets")).toBe(true);
    expect(row.hasAttribute("data-card-swing-clip")).toBe(false);
    const face = parseFloat(row.style.getPropertyValue("--art-crop-w"));
    const gap = parseFloat(row.style.columnGap);
    expect(3 * face + 2 * gap).toBeLessThanOrEqual(width);
    // And each card still has a target to itself.
    expect(face + gap).toBeGreaterThanOrEqual(44);
  });

  // Two cards that nearly fill a line, then a staggered pair: any count of the lines is a pixel from wrong.
  it("keeps a row that takes the floor inside its band however its cards wrap", () => {
    vi.stubGlobal("ResizeObserver", MeasuredResizeObserver);
    size(568, 320);
    const built = [creature("Savannah Lions", 101, 2, 1), creature("Grizzly Bears", 102), creature("Soldier", 103, 1, 1), creature("Soldier", 104, 1, 1)]
      .map((object) => object.build());
    const state = gameStateFactory.withPlayers(0, 1).withObjects(...built).priority(0).build();
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for });
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop" });
    const groups = buildPlayerBattlefieldView(state, 0, false).creatures;
    const { container } = render(<div data-rail-padded=""><div><BattlefieldRow groups={groups} rowType="creatures" /></div></div>);
    const row = container.querySelector<HTMLElement>("[data-battlefield-row]")!;
    const observer = observers.find((candidate) => candidate.targets.has(row.parentElement!))!;
    act(() => observer.deliver(row.parentElement!, 125, 110));
    expect([row.hasAttribute("data-rail-targets"), row.style.overflowY, row.style.maxHeight]).toEqual([false, "auto", "110px"]);
    expect(row.hasAttribute("data-card-swing-clip")).toBe(true);
  });
});
