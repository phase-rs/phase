import { afterEach, describe, expect, it } from "vitest";

import {
  pendingCastHoldFallbackRect,
  pendingCastHoldNameReach,
  pendingCastHoldPose,
  pendingCastHoldReach,
  pendingCastHoldSlot,
  pendingCastHoldTagReach,
  stackCardPose,
} from "../stackAnchor.ts";
import {
  stackCornerBadgeGeometry, stackNameTagHitTopPx, stackNameTagLeftPx, stackNameTagMaxWidthPx,
  stackNameTagPillHeightPx, stackNameTagPillOffsetPx,
} from "../../components/stack/stackLayout.ts";

const widthDescriptor = Object.getOwnPropertyDescriptor(window, "innerWidth");
const heightDescriptor = Object.getOwnPropertyDescriptor(window, "innerHeight");

function setViewport(width: number, height: number): void {
  Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: height });
}

function box(attributes: Record<string, string>, rect: DOMRect): void {
  const el = document.createElement("div");
  for (const [name, value] of Object.entries(attributes)) el.setAttribute(name, value);
  el.getBoundingClientRect = () => rect;
  document.body.appendChild(el);
}

describe("stackCardPose", () => {
  afterEach(() => { document.body.innerHTML = ""; });

  const layOut = (entryTop: number) => {
    box({ "data-testid": "stack-panel" }, new DOMRect(700, 100, 200, 300));
    box({ "data-stack-pile-scroller": "" }, new DOMRect(700, 140, 200, 200));
    box({ "data-stack-entry": "7" }, new DOMRect(720, entryTop, 100, 140));
  };

  it("aims at an entry the stack shows all of", () => {
    layOut(160);
    expect(stackCardPose(7)).toMatchObject({ x: 770, y: 230, w: 100, h: 140 });
  });

  it.each([["partly clipped", 300], ["scrolled out", 500]])("aims at the panel for a %s entry", (_label, top) => {
    layOut(top);
    expect(stackCardPose(7)).toMatchObject({ x: 800, y: 250, w: 80, h: 112 });
  });

  it("has no aim for a card with no entry", () => {
    layOut(160);
    expect(stackCardPose(8)).toBeNull();
  });
});

describe("pendingCastHoldFallbackRect", () => {
  afterEach(() => {
    document.body.innerHTML = "";
    if (widthDescriptor) Object.defineProperty(window, "innerWidth", widthDescriptor);
    if (heightDescriptor) Object.defineProperty(window, "innerHeight", heightDescriptor);
  });

  it("keeps the old left-edge pose in px, fully on screen", () => {
    setViewport(1024, 768);
    const rect = pendingCastHoldFallbackRect()!;
    expect(rect.left).toBeCloseTo(51.2, 5);
    expect(rect.top).toBeCloseTo(291.84, 5);
    expect(rect.width).toBe(80);
    expect(rect.height).toBe(112);
  });

  it("shrinks uniformly and clamps fully on screen when the viewport is smaller", () => {
    setViewport(60, 100);
    const rect = pendingCastHoldFallbackRect();
    expect(rect).toEqual(new DOMRect(0, 16, 60, 84));
  });

  it("stays clear of an open game log panel on a short phone", () => {
    setViewport(568, 320);
    box({ "data-game-log-panel": "" }, new DOMRect(0, 160, 568, 160));
    const rect = pendingCastHoldFallbackRect()!;
    expect(rect.top + rect.height).toBeLessThanOrEqual(160);
    expect(rect.left).toBeGreaterThanOrEqual(0);
    expect(rect.bottom).toBeLessThanOrEqual(320);
  });

  it("stays clear of hand cards, fan wing cards and the lifted hand container", () => {
    setViewport(1024, 768);
    const blockers = [
      new DOMRect(40, 280, 120, 150),
      new DOMRect(280, 300, 200, 120),
      new DOMRect(0, 430, 1024, 140),
    ];
    box({ "data-hand-card": "" }, blockers[0]);
    box({ "data-zone-fan-card": "Graveyard" }, blockers[1]);
    box({ "data-hand-lift": "" }, blockers[2]);
    const rect = pendingCastHoldFallbackRect()!;
    expect(rect).not.toBeNull();
    for (const blocker of blockers) {
      expect(
        rect.left < blocker.right && rect.right > blocker.left
        && rect.top < blocker.bottom && rect.bottom > blocker.top,
      ).toBe(false);
    }
    expect(rect.left).toBeGreaterThanOrEqual(0);
    expect(rect.top).toBeGreaterThanOrEqual(0);
    expect(rect.right).toBeLessThanOrEqual(1024);
    expect(rect.bottom).toBeLessThanOrEqual(768);
  });

  it("returns null instead of overlapping a blocker when no clear spot exists", () => {
    setViewport(1024, 768);
    box({ "data-hand-lift": "" }, new DOMRect(0, 0, 1024, 768));
    expect(pendingCastHoldFallbackRect()).toBeNull();
  });
});

describe("pendingCastHoldSlot", () => {
  afterEach(() => {
    document.body.innerHTML = "";
    if (widthDescriptor) Object.defineProperty(window, "innerWidth", widthDescriptor);
    if (heightDescriptor) Object.defineProperty(window, "innerHeight", heightDescriptor);
  });

  const layOut = (entry: DOMRect) => {
    setViewport(1024, 768);
    const panel = document.createElement("div");
    panel.setAttribute("data-testid", "stack-panel");
    panel.getBoundingClientRect = () => new DOMRect(700, 100, 200, 300);
    panel.style.overflow = "hidden";
    const scroller = document.createElement("div");
    scroller.setAttribute("data-stack-pile-scroller", "");
    scroller.getBoundingClientRect = () => new DOMRect(700, 140, 200, 200);
    scroller.style.overflowY = "auto";
    const node = document.createElement("div");
    node.setAttribute("data-stack-entry", "7");
    node.getBoundingClientRect = () => entry;
    scroller.appendChild(node);
    panel.appendChild(scroller);
    document.body.appendChild(panel);
  };

  it("stands exactly on an entry that fits with its Casting tag reach inside the panel", () => {
    layOut(new DOMRect(720, 160, 100, 140));
    const slot = pendingCastHoldSlot(7);
    expect(slot).toMatchObject({ mode: "in-slot" });
    expect(slot.rect).toEqual(new DOMRect(720, 160, 100, 140));
    const reach = pendingCastHoldTagReach(100, 140);
    expect(slot.rect.top - reach.top).toBeGreaterThanOrEqual(140 - 1e-6);
    expect(slot.rect.right + reach.right).toBeLessThanOrEqual(900 + 1e-6);
  });

  it("shrinks an entry taller than the panel's visible box, keeping its aspect and Casting tag reach inside", () => {
    layOut(new DOMRect(712, 120, 100, 194));
    const slot = pendingCastHoldSlot(7);
    expect(slot.mode).toBe("in-slot");
    const reach = pendingCastHoldTagReach(slot.rect.width, slot.rect.height);
    const innerHeight = 200 - reach.top - reach.bottom;
    expect(slot.rect.left).toBeCloseTo(712, 5);
    expect(slot.rect.height).toBeCloseTo(innerHeight, 5);
    expect(slot.rect.width).toBeCloseTo(innerHeight * 100 / 194, 5);
    expect(slot.rect.left).toBeGreaterThanOrEqual(700 - 1e-6);
    expect(slot.rect.right + reach.right).toBeLessThanOrEqual(900 + 1e-6);
    expect(slot.rect.top - reach.top).toBeGreaterThanOrEqual(140 - 1e-6);
    expect(slot.rect.bottom + reach.bottom).toBeLessThanOrEqual(340 + 1e-6);
  });

  it("fits an entry that is fully scrolled out inside the panel visible box", () => {
    layOut(new DOMRect(720, 500, 100, 140));
    const slot = pendingCastHoldSlot(7);
    expect(slot.mode).toBe("in-slot");
    expect(slot.rect).toEqual(new DOMRect(720, 200, 100, 140));
  });

  it("keeps the Casting tag inside the panel when the entry touches its top and right edges", () => {
    layOut(new DOMRect(820, 140, 100, 140));
    const slot = pendingCastHoldSlot(7);
    expect(slot.mode).toBe("in-slot");
    const reach = pendingCastHoldTagReach(slot.rect.width, slot.rect.height);
    expect(slot.rect.top - reach.top).toBeCloseTo(140, 5);
    expect(slot.rect.left).toBeCloseTo(900 - reach.right - slot.rect.width, 5);
    expect(slot.rect.bottom + reach.bottom).toBeLessThanOrEqual(340 + 1e-6);
  });

  it("draws no copy when the stack panel is too small to fit a readable copy", () => {
    setViewport(390, 844);
    const panel = document.createElement("div");
    panel.setAttribute("data-testid", "stack-panel");
    panel.getBoundingClientRect = () => new DOMRect(0, 0, 80, 60);
    const scroller = document.createElement("div");
    scroller.setAttribute("data-stack-pile-scroller", "");
    scroller.getBoundingClientRect = () => new DOMRect(0, 0, 80, 60);
    const entry = document.createElement("div");
    entry.setAttribute("data-stack-entry", "7");
    entry.getBoundingClientRect = () => new DOMRect(0, 0, 100, 140);
    scroller.appendChild(entry);
    panel.appendChild(scroller);
    document.body.appendChild(panel);
    const slot = pendingCastHoldSlot(7);
    expect(slot.mode).toBe("none");
    expect(slot.rect).toEqual(new DOMRect(0, 0, 0, 0));
  });

  it("draws no copy when the collapsed tab cannot hold a readable copy", () => {
    setViewport(1024, 768);
    box({ "data-testid": "stack-collapsed-tab" }, new DOMRect(620, 210, 44, 64));
    const slot = pendingCastHoldSlot(7);
    expect(slot.mode).toBe("none");
    expect(slot.rect).toEqual(new DOMRect(0, 0, 0, 0));
  });

  it("uses the clamped left-edge fallback only when no stack UI is measurable", () => {
    setViewport(1024, 768);
    const slot = pendingCastHoldSlot(7);
    expect(slot.mode).toBe("fallback");
    expect(slot.rect.left).toBeCloseTo(51.2, 5);
    expect(slot.rect.top).toBeCloseTo(291.84, 5);
    expect(slot.rect.width).toBe(80);
    expect(slot.rect.height).toBe(112);
  });

  it("draws no fallback copy when every spot overlaps a blocker", () => {
    setViewport(1024, 768);
    box({ "data-hand-lift": "" }, new DOMRect(0, 0, 1024, 768));
    const slot = pendingCastHoldSlot(7);
    expect(slot.mode).toBe("none");
    expect(slot.rect).toEqual(new DOMRect(0, 0, 0, 0));
  });
});

describe("pendingCastHoldTagReach", () => {
  it("derives the tag reach from the badge's own style geometry", () => {
    for (const [width, height] of [[100, 140], [139, 194], [44, 64]] as const) {
      const badge = stackCornerBadgeGeometry(width, height);
      expect(pendingCastHoldTagReach(width, height)).toEqual({
        top: Math.max(0, -badge.top),
        bottom: Math.max(0, badge.top + badge.height - height),
        right: 4,
      });
    }
    expect(pendingCastHoldTagReach(100, 140).top).toBeGreaterThanOrEqual(8);
    expect(pendingCastHoldTagReach(100, 140).bottom).toBe(0);
  });
});

describe("pendingCastHoldNameReach", () => {
  afterEach(() => {
    document.body.innerHTML = "";
    if (widthDescriptor) Object.defineProperty(window, "innerWidth", widthDescriptor);
    if (heightDescriptor) Object.defineProperty(window, "innerHeight", heightDescriptor);
  });

  it("derives the caster pill's reach from the name tag's own style geometry", () => {
    for (const [width, height] of [[100, 140], [139, 194], [44, 64]] as const) {
      const cardSize = { width, height };
      const left = stackNameTagLeftPx(cardSize, true, "left", false, false);
      const top = stackNameTagHitTopPx(height) + stackNameTagPillOffsetPx(height);
      const pillHeight = stackNameTagPillHeightPx(height);
      const pillWidth = Math.max(pillHeight, Math.min(stackNameTagMaxWidthPx(height), width * 0.65));
      expect(pendingCastHoldNameReach(width, height)).toEqual({
        top: Math.max(0, -top),
        bottom: Math.max(0, top + pillHeight - height),
        left: Math.max(0, -left),
        right: Math.max(0, left + pillWidth - width),
      });
    }
    expect(pendingCastHoldNameReach(100, 140)).toEqual({ top: 0, bottom: 0, left: 0, right: 0 });
    // A card too short for the pill below its title reaches past its bottom edge.
    expect(pendingCastHoldNameReach(40, 32).bottom).toBeGreaterThan(0);
    // A card narrower than its left inset plus the pill's floor reaches past its right edge.
    expect(pendingCastHoldNameReach(20, 140).right).toBeGreaterThan(0);
  });

  it("fits the held copy inside the panel together with the caster pill's reach", () => {
    layOutForReach(new DOMRect(0, 10, 100, 40));
    const panelHeight = 60;
    const stateWithPanel = withPanelHeight(panelHeight);
    const slot = stateWithPanel();
    expect(slot.mode).toBe("in-slot");
    const reach = pendingCastHoldReach(slot.rect.width, slot.rect.height);
    expect(slot.rect.top - reach.top).toBeGreaterThanOrEqual(0 - 1e-6);
    expect(slot.rect.bottom + reach.bottom).toBeLessThanOrEqual(panelHeight + 1e-6);
  });

  it("draws no copy when a short panel cannot also keep the caster pill inside", () => {
    layOutForReach(new DOMRect(0, 10, 100, 40));
    const slot = withPanelHeight(48)();
    expect(slot.mode).toBe("none");
    expect(slot.rect).toEqual(new DOMRect(0, 0, 0, 0));
  });
});

function layOutForReach(entry: DOMRect) {
  setViewport(1024, 768);
  document.body.innerHTML = "";
  const panel = document.createElement("div");
  panel.setAttribute("data-testid", "stack-panel");
  panel.style.overflow = "hidden";
  const scroller = document.createElement("div");
  scroller.setAttribute("data-stack-pile-scroller", "");
  scroller.style.overflowY = "auto";
  const node = document.createElement("div");
  node.setAttribute("data-stack-entry", "7");
  node.getBoundingClientRect = () => entry;
  scroller.appendChild(node);
  panel.appendChild(scroller);
  document.body.appendChild(panel);
}

function withPanelHeight(height: number) {
  document.querySelector<HTMLElement>('[data-testid="stack-panel"]')!.getBoundingClientRect =
    () => new DOMRect(0, 0, 800, height);
  document.querySelector<HTMLElement>("[data-stack-pile-scroller]")!.getBoundingClientRect =
    () => new DOMRect(0, 0, 800, height);
  return () => pendingCastHoldSlot(7);
}

describe("pendingCastHoldPose", () => {
  afterEach(() => {
    document.body.innerHTML = "";
    if (widthDescriptor) Object.defineProperty(window, "innerWidth", widthDescriptor);
    if (heightDescriptor) Object.defineProperty(window, "innerHeight", heightDescriptor);
  });

  it("agrees with the clamped fallback before mount and measures the copy once mounted", () => {
    setViewport(1024, 768);
    const planned = pendingCastHoldPose();
    expect(planned).not.toBeNull();
    expect(planned!.x).toBeCloseTo(91.2, 5);
    expect(planned!.y).toBeCloseTo(347.84, 5);
    expect(planned).toMatchObject({ w: 80, h: 112, angleDeg: 0 });
    box({ "data-pending-cast-hold": "7" }, new DOMRect(40, 350, 80, 112));
    expect(pendingCastHoldPose()).toEqual({ x: 80, y: 406, w: 80, h: 112, angleDeg: 0 });
  });

  it("aims at the collapsed tab when the stack UI cannot fit the held copy", () => {
    setViewport(1024, 768);
    box({ "data-testid": "stack-collapsed-tab" }, new DOMRect(620, 210, 44, 64));
    expect(pendingCastHoldPose(7)).toEqual({ x: 642, y: 242, w: 80, h: 112, angleDeg: 0 });
  });

  it("aims at the stack panel when the entry cannot fit and the entry is clipped", () => {
    setViewport(1024, 768);
    const panel = document.createElement("div");
    panel.setAttribute("data-testid", "stack-panel");
    panel.getBoundingClientRect = () => new DOMRect(100, 60, 80, 60);
    panel.style.overflow = "hidden";
    const scroller = document.createElement("div");
    scroller.setAttribute("data-stack-pile-scroller", "");
    scroller.getBoundingClientRect = () => new DOMRect(100, 60, 80, 60);
    scroller.style.overflowY = "auto";
    const entry = document.createElement("div");
    entry.setAttribute("data-stack-entry", "7");
    entry.getBoundingClientRect = () => new DOMRect(100, 60, 100, 140);
    scroller.appendChild(entry);
    panel.appendChild(scroller);
    document.body.appendChild(panel);
    expect(pendingCastHoldPose(7)).toEqual({ x: 140, y: 90, w: 80, h: 112, angleDeg: 0 });
  });

  it("has no aim when the fallback is blocked and no stack UI exists", () => {
    setViewport(1024, 768);
    box({ "data-hand-lift": "" }, new DOMRect(0, 0, 1024, 768));
    expect(pendingCastHoldPose(7)).toBeNull();
  });
});
