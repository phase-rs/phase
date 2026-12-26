import { afterEach, describe, expect, it, vi } from "vitest";

import { calloutPassesStillMouse, elementInCardHover, pointerOverCardHover } from "../cardHoverProbe.ts";

// jsdom has no hover state: these stand in for the browser's `:hover` hit-test.
function hover(card: Element | null, exempt: Element | null) {
  vi.spyOn(document, "querySelector").mockImplementation((selector: string) =>
    selector === "[data-card-hover]:hover" ? card : null);
  if (card) {
    vi.spyOn(card, "querySelector").mockImplementation((selector: string) =>
      selector === "[data-card-hover-exempt]:hover" ? exempt : null);
  }
}

function stackCard() {
  const card = document.createElement("div");
  card.setAttribute("data-card-hover", "");
  const art = document.createElement("img");
  const tab = document.createElement("button");
  tab.setAttribute("data-card-hover-exempt", "");
  const glyph = document.createElement("span");
  tab.append(glyph);
  card.append(art, tab);
  return { card, art, tab, glyph };
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("cardHoverProbe", () => {
  it("counts the pointer on a card, not on a control of its own inside it", () => {
    const { card, tab } = stackCard();
    hover(card, null);
    expect(pointerOverCardHover()).toBe(true);
    hover(card, tab);
    expect(pointerOverCardHover()).toBe(false);
    hover(null, null);
    expect(pointerOverCardHover()).toBe(false);
  });

  it("tells the stack's bubble under the pointer while it moves, and not once it rests", () => {
    const bubble = document.createElement("div");
    vi.spyOn(document, "querySelector").mockImplementation((selector: string) =>
      selector === "[data-stack-callout-moving]:not([data-stack-callout-mouse-moved]):hover" && bubble.hasAttribute("data-stack-callout-moving") ? bubble : null);
    bubble.setAttribute("data-stack-callout-moving", "");
    expect(calloutPassesStillMouse()).toBe(true);
    expect(pointerOverCardHover()).toBe(false);
    bubble.removeAttribute("data-stack-callout-moving");
    expect(calloutPassesStillMouse()).toBe(false);
  });

  it("places an element in its card unless it is inside an exempt control", () => {
    const { art, tab, glyph } = stackCard();
    expect(elementInCardHover(art)).toBe(true);
    expect(elementInCardHover(tab)).toBe(false);
    expect(elementInCardHover(glyph)).toBe(false);
    expect(elementInCardHover(document.createElement("div"))).toBe(false);
    expect(elementInCardHover(null)).toBe(false);
  });
});
