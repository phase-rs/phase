import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { watchStatusLane } from "../statusLaneLayout";

const INSET = "--status-measured-bottom";
const PILL_HEIGHT = 8;
let root: HTMLDivElement;
let stopWatching: (() => void) | undefined;

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame"] });
  root = document.createElement("div");
  root.dataset.gameBoardColumn = "";
  document.body.append(root);
});

afterEach(() => {
  stopWatching?.();
  stopWatching = undefined;
  root.remove();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

function watchCard(initialTop: number, initialInset = "", { pillKeepsSize = false } = {}) {
  const scrollport = document.createElement("div");
  scrollport.dataset.cardSwingClip = "";
  const card = document.createElement("div");
  card.dataset.permanentCard = "";
  card.dataset.tapAngle = "30";
  const lane = document.createElement("div");
  const trigger = document.createElement("button");
  lane.append(trigger);
  card.append(lane);
  scrollport.append(card);
  root.append(scrollport);
  if (initialInset) lane.style.setProperty(INSET, initialInset);

  const zoom = 2;
  Object.defineProperty(lane, "currentCSSZoom", { value: zoom });
  const cos = Math.cos(Math.PI / 6);
  const sin = Math.sin(Math.PI / 6);
  let faceTop = initialTop;
  function rect(left: number, top: number, width: number, height: number) {
    return new DOMRect(
      zoom * (left * cos - (top + height) * sin), faceTop + zoom * (left * sin + top * cos),
      zoom * (width * cos + height * sin), zoom * (width * sin + height * cos),
    );
  }

  const inset = () => lane.style.getPropertyValue(INSET);
  const bottom = () => parseFloat(inset() || "0");
  const laneHeight = () => Math.max(0, 20.5 - bottom());
  vi.spyOn(window, "getComputedStyle").mockImplementation((element) => {
    const style: Partial<CSSStyleDeclaration> = element === lane
      ? { bottom: `${bottom()}px`, width: "50px", height: `${laneHeight()}px`, getPropertyValue: () => "0px" }
      : { transform: "none" };
    return style as CSSStyleDeclaration;
  });
  vi.spyOn(scrollport, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 200, 100));
  vi.spyOn(card, "getBoundingClientRect").mockImplementation(() => rect(0, 0, 50, 60));
  vi.spyOn(lane, "getBoundingClientRect").mockImplementation(() => rect(0, 39.5, 50, laneHeight()));
  vi.spyOn(trigger, "getBoundingClientRect").mockImplementation(() => {
    const height = pillKeepsSize ? PILL_HEIGHT : Math.min(PILL_HEIGHT, laneHeight());
    return height ? rect(15, 60 - bottom() - height, 20, height) : new DOMRect();
  });
  stopWatching = watchStatusLane(lane);

  return {
    inset,
    laneHeight,
    scrollTo(top: number) {
      faceTop = top;
      root.dispatchEvent(new Event("scroll"));
      vi.advanceTimersToNextFrame();
    },
  };
}

it.each([{ side: "below", top: 100 }, { side: "above", top: -200 }])(
  "does not inset a card wholly $side the scrollport and preserves its pill when scrolled into view",
  ({ top }) => {
    const card = watchCard(top);
    vi.advanceTimersToNextFrame();
    expect(card.inset()).toBe("");

    card.scrollTo(70);
    expect(card.inset()).not.toBe("");
    expect(card.laneHeight()).toBeGreaterThanOrEqual(PILL_HEIGHT);
  },
);

it("clears a stale inset that already collapsed the trigger", () => {
  const card = watchCard(70, "50px");
  vi.advanceTimersToNextFrame();
  expect(card.inset()).toBe("");

  card.scrollTo(70);
  expect(card.inset()).not.toBe("");
  expect(card.laneHeight()).toBeGreaterThanOrEqual(PILL_HEIGHT);
});

it("measures a tilted lane again after dropping the inset that took its room, though its pill kept its size", () => {
  const card = watchCard(70, "50px", { pillKeepsSize: true });
  vi.advanceTimersToNextFrame();
  expect(card.inset()).toBe("");

  // Nothing resizes, scrolls or mutates from here.
  vi.advanceTimersToNextFrame();
  expect(card.inset()).not.toBe("");
  expect(card.laneHeight()).toBeGreaterThanOrEqual(PILL_HEIGHT);
});

it.each(["data-card-swing-clip", "data-opponent-rows-scroller"])(
  "only insets a lane for the part of a neighbour visible in its own %s",
  (attribute) => {
    const card = watchCard(-45);
    const scrollport = document.createElement("div");
    scrollport.setAttribute(attribute, "");
    const neighbour = document.createElement("div");
    neighbour.dataset.permanentCard = "";
    const sibling = neighbour.cloneNode() as HTMLElement;
    scrollport.append(neighbour, sibling);
    root.append(scrollport);
    const measure = vi.spyOn(scrollport, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 92, 200, 50));
    let top = 84;
    vi.spyOn(neighbour, "getBoundingClientRect").mockImplementation(() => new DOMRect(10, top, 20, 8));
    vi.spyOn(sibling, "getBoundingClientRect").mockReturnValue(new DOMRect(150, 94, 20, 8));

    vi.advanceTimersToNextFrame();
    expect(card.inset()).toBe("0px");
    expect(measure).toHaveBeenCalledTimes(1);

    top = 90;
    scrollport.dispatchEvent(new Event("scroll"));
    vi.advanceTimersToNextFrame();
    expect(card.inset()).toBe("2px");
    expect(measure).toHaveBeenCalledTimes(2);

    top = 94;
    scrollport.dispatchEvent(new Event("scroll"));
    vi.advanceTimersToNextFrame();
    expect(card.inset()).toBe("1px");
    expect(measure).toHaveBeenCalledTimes(3);
  },
);

it("preserves the same-scrollport lip for a partly visible neighbour", () => {
  const card = watchCard(-85);
  const neighbour = document.createElement("div");
  neighbour.dataset.permanentCard = "";
  root.querySelector("[data-card-swing-clip]")!.append(neighbour);
  vi.spyOn(neighbour, "getBoundingClientRect").mockReturnValue(new DOMRect(0, -10, 20, 65));

  vi.advanceTimersToNextFrame();
  expect(card.inset()).toBe("2px");
});
