import { afterEach, describe, expect, it } from "vitest";

import {
  computeHandInsertionSlot,
  computeHandInsertionMarker,
  computeFlankDisplacement,
  computeGapPx,
  computeReorderedHand,
  flankingHandIndices,
  isHandPermutation,
  VISIBLE_GAP_FRACTION,
} from "../handInsertionSlot.ts";
import {
  HAND_FAN_HOVER_Y,
  HAND_FAN_RESTING_Y,
  HAND_SLIM_MIN_SPACING_PX,
  handDropZone,
  handFanGeometry,
  handFanVerticalMetrics,
  handHoldPatchGeometry,
  insideHandDropZone,
  opponentHandFanSizingStyle,
  playerHandFanSizingStyle,
  slimHandCardRotation,
  SLIM_HAND_SPRING,
  slimHandCardTransition,
  slimHandCardY,
  slimHandRestingPose,
  slimHandRestingY,
  slimHandTiltOverhang,
} from "../handFanPresentation.ts";
import { spreadFactor } from "../../card/fanGeometry.ts";

describe("player hand fan presentation", () => {
  it("uses the wide and shallow horizontal fan profile", () => {
    const fan = handFanGeometry(8);

    expect(fan.rotation(0)).toBeCloseTo(-12);
    expect(fan.rotation(7)).toBeCloseTo(12);
    expect(fan.arc(0)).toBeCloseTo(32);
  });

  it("caps a large hand's cards by the same free width as the fan spacing", () => {
    expect(playerHandFanSizingStyle(20)).toMatchObject({
      "--hand-card-w":
        "min(calc(var(--card-w) * var(--hand-card-scale)), calc(var(--hand-fan-width-budget, 92vw) / 5.50))",
      "--hand-card-h": "calc(var(--hand-card-w) * 1.4)",
    });
  });

  it("budgets a whole card at the start of every run in the row", () => {
    // Seven hand cards and a companion: 5.5 card widths of fan, plus the 0.36
    // the profile would have overlapped across the one seam.
    expect(playerHandFanSizingStyle(8, 2)).toMatchObject({
      "--hand-card-w": expect.stringContaining("/ 5.86)"),
    });
    expect(String(handFanGeometry(8, "--hand-card-w", 1, 2).overlap))
      .toContain("(var(--hand-fan-width-budget, 92vw) - var(--hand-card-w) * 2) / 6");
    // Every card its own run: nothing left to tighten.
    expect(handFanGeometry(3, "--hand-card-w", 1, 3).overlap).not.toContain("--hand-fan-width-budget");
  });

  it("never spreads a large hand wider than its card-width cap assumes", () => {
    for (const cards of [8, 23, 24, 30, 40, 60]) {
      const floor = /var\(--hand-card-w\) \* -([\d.]+)\)/.exec(String(handFanGeometry(cards).overlap));
      const drawn = 1 + (cards - 1) * (1 - Number(floor?.[1]));
      // The cap divides the budget by `spreadFactor`; the drawn fan, in card
      // widths, must not exceed that divisor.
      expect(drawn, `${cards} cards`).toBeLessThanOrEqual(spreadFactor(cards, "wide") + 0.01);
    }
  });

  it("tightens the fan's overlap within the same width budget that caps the cards", () => {
    const wide = handFanGeometry(8, "--hand-card-w");
    expect(wide.overlap).toContain("var(--hand-fan-width-budget, 92vw)");
    expect(wide.overlap).toContain("var(--hand-card-w) * -0.8");
    // Only the player's own fan is budgeted; another surface keeps the raw overlap.
    expect(handFanGeometry(8, "--opponent-hand-card-w").overlap).not.toContain("--hand-fan-width-budget");
    expect(handFanGeometry(1, "--hand-card-w").overlap).not.toContain("--hand-fan-width-budget");
  });

  it("sizes the opponent's mirrored fan from the base card, not the hand's budget", () => {
    expect(opponentHandFanSizingStyle()).toMatchObject({
      "--opponent-hand-card-w": "calc(var(--card-w) * 0.78)",
      "--opponent-hand-card-h": "calc(var(--card-h) * 0.78)",
    });
  });

  it("shrinks a slim hand's card only when minimum strips cannot fit the budget", () => {
    const width = (cards: number) =>
      String((playerHandFanSizingStyle(cards, 1, true) as Record<string, string>)["--hand-card-w"]);
    const base = "calc(var(--card-w) * var(--hand-card-scale))";
    const capped = `var(--hand-card-viewport-cap, ${base})`;
    // One card has no strips to lose.
    expect(width(1)).toBe(`min(${base}, ${capped})`);
    for (const cards of [2, 10, 30, 60]) {
      // The only hand-count term: the budget less one minimum strip per further
      // card, over one card with its tilted ends. Never a spread divisor, so the
      // face keeps its size until that runs out.
      const tilt = handFanGeometry(cards, "--hand-card-w", 1, 1, true).rotation(0);
      const ends = (1 + 2 * slimHandTiltOverhang(tilt).x).toFixed(4);
      const fit = `max(1.5rem, calc((var(--hand-fan-width-budget, 92vw) - ${(cards - 1) * HAND_SLIM_MIN_SPACING_PX}px) / ${ends}))`;
      expect(width(cards), `${cards} cards`).toBe(`min(${base}, ${capped}, ${fit})`);
    }
  });

  it("tightens a slim hand's overlap past the old 0.8 clamp instead of widening the fan", () => {
    const tight = String(handFanGeometry(60, "--hand-card-w", 1, 1, true).overlap);
    // No profile 0.8 clamp: the one floor stops the runs passing each other,
    // and sits under the strip the card-width cap keeps, so it cannot push the
    // fan out of its lane.
    expect(tight).toContain("max(calc(var(--hand-card-w) * -1), ");
    expect(tight).not.toMatch(/var\(--hand-card-w\) \* -0\.8\)/);
    expect(HAND_SLIM_MIN_SPACING_PX).toBeGreaterThan(0);
  });

  it("fits the slim fan (wings, hand, companion runs included) inside its width budget at every size", () => {
    // 1440x900 desktop: ~1130px budget for one ~137px card.
    const cardWidth = 137;
    const budget = cardWidth * 8.25;
    for (const cards of [1, 7, 15, 30, 60]) {
      if (cards === 1) {
        expect(cardWidth).toBeLessThanOrEqual(budget);
        continue;
      }
      const overlap = String(handFanGeometry(cards, "--hand-card-w", 1, 1, true).overlap);
      const profile = Number(/min\(calc\(var\(--hand-card-w\) \* -([\d.]+)\)/.exec(overlap)?.[1]);
      // The tilted end cards' corners are held out of the budget.
      const tilt = 2 * slimHandTiltOverhang(handFanGeometry(cards, "--hand-card-w", 1, 1, true).rotation(0)).x * cardWidth;
      const fit = (budget - cardWidth - tilt) / (cards - 1) - cardWidth;
      const chosen = Math.max(-cardWidth, Math.min(-profile * cardWidth, fit));
      const total = cardWidth + (cards - 1) * (cardWidth + chosen);
      expect(cardWidth + chosen, `${cards} cards keeps a visible strip`).toBeGreaterThan(0);
      const natural = -profile * cardWidth <= fit;
      if (!natural) expect(total + tilt, `${cards} cards with tilted ends`).toBeLessThanOrEqual(budget + 0.01);
      expect(total, `${cards} cards`).toBeLessThanOrEqual(budget + 0.001);
      expect(overlap).toContain(`var(--hand-card-w) * ${(1 + tilt / cardWidth).toFixed(4)}`);
      // One continuous hand: extra runs must not widen the fan.
      for (const sections of [2, 4]) {
        expect(handFanGeometry(cards, "--hand-card-w", 1, sections, true).overlap, `${sections} runs`).toBe(overlap);
      }
    }
  });

  it("builds the slim resting pose from the peek drop and the hand's raise", () => {
    const fan = handFanGeometry(7, "--hand-card-w", 1, 1, true);
    const width = 140;
    for (let position = 0; position < 7; position++) {
      const deep = slimHandRestingPose(fan, position, { drop: 90, width });
      const shallow = slimHandRestingPose(fan, position, { drop: 120, width });
      // The hand places each card at restingY + arc through slimHandCardY.
      expect(deep.y).toBeCloseTo(slimHandRestingY(90, width, fan.rotation(position)) + deep.arcOffset);
      // A lower peek (larger drop) moves every card down by exactly that much.
      expect(shallow.y - deep.y).toBeCloseTo(30);
      expect(deep.rotation).toBe(fan.rotation(position));
      // A raised hand lifts every card by the raise and nothing else.
      expect(slimHandRestingPose(fan, position, { drop: 90, width }, -50).y - deep.y).toBeCloseTo(-50);
    }
  });

  it("straightens an active card and returns it to the fan's tilt at rest", () => {
    expect(slimHandCardRotation(-12, true)).toBe(0);
    expect(slimHandCardRotation(-12, false)).toBe(-12);
    expect(slimHandCardRotation(12, true)).toBe(0);
  });

  it("raises a selected or lifted card from its own resting Y, portrait clearance included", () => {
    // Portrait's resting Y is negative (the landscape adjustment becomes the
    // card's own clearance). A raised pose that dropped that term would spring a
    // returned card home `-restingY` px below the spot it lifted from.
    expect(slimHandCardY(0, -40, 10, "resting")).toBe(-30);
    expect(slimHandCardY(0, -40, 10, "selected")).toBe(-78);
    expect(slimHandCardY(-50, -40, 10, "lifted")).toBe(-136);
    // The wide hand has no raise and no arc, so the poses are plain offsets.
    expect(slimHandCardY(0, 48, 0, "resting")).toBe(48);
  });

  it("lifts and settles on one spring that does not overshoot, and stays instant under reduced motion", () => {
    const { stiffness, damping } = SLIM_HAND_SPRING;
    expect(damping).toBeGreaterThanOrEqual(2 * Math.sqrt(stiffness));
    expect(slimHandCardTransition(true, true, false)).toMatchObject({ type: "spring", stiffness, damping });
    expect(slimHandCardTransition(false, true, false)).toEqual(slimHandCardTransition(true, true, false));
    // Twice the time, same shape.
    expect(slimHandCardTransition(true, true, false, 2)).toMatchObject({ stiffness: stiffness / 4, damping: damping / 2 });
    // A card still dealing in keeps the old stagger timing.
    expect(slimHandCardTransition(false, false, false)).toMatchObject({ duration: 0.25 });
    expect(slimHandCardTransition(true, true, true).duration).toBe(0);
    expect(slimHandCardTransition(false, true, true).duration).toBe(0);
  });

  it("measures the tilt's overhang from the upright face", () => {
    expect(slimHandTiltOverhang(0)).toEqual({ x: 0, y: 0 });
    const overhang = slimHandTiltOverhang(12);
    // Rotation is about the centre: the painted box loses this much on each side
    // of the upright face, which is the width the fan budget must hold back.
    expect(overhang.x).toBeCloseTo(0.1346, 3);
    expect(overhang.y).toBeCloseTo(0.0887, 3);
  });

  it("classifies a slim hand's drop by the peek it shows, not the hidden card height", () => {
    // 400px of container, of which the bar leaves the bottom 80px visible.
    const bounds = { left: 100, right: 900, top: 200, bottom: 600 };
    const zone = handDropZone(bounds, true, 80);
    expect(zone).toEqual({ left: 100, right: 900, top: 520, bottom: 600 });
    // Released above the peek: a cast, even with the sideways drift a reorder
    // would otherwise accept.
    expect(insideHandDropZone(zone, 500, 500)).toBe(false);
    expect(insideHandDropZone(zone, 500, 560)).toBe(true);
    expect(insideHandDropZone(zone, 80, 560)).toBe(false);
  });

  it("keeps a phone or compact hand's full container as its drop band", () => {
    const bounds = { left: 0, right: 300, top: 100, bottom: 400 };
    expect(handDropZone(bounds, false, 80)).toMatchObject({ top: 100, bottom: 400 });
  });

  it("never starts a portrait slim hand's drop band above its own box", () => {
    const bounds = { left: 0, right: 300, top: 100, bottom: 400 };
    // Portrait peeks the whole card plus its tilted corners, more than the box.
    expect(handDropZone(bounds, true, 500).top).toBe(100);
  });

  it("lifts a slim hand's drop band with the cards an expanded hand raises", () => {
    const bounds = { left: 0, right: 300, top: 100, bottom: 400 };
    expect(handDropZone(bounds, true, 80, 50).top).toBe(270);
    // The portrait clamp still runs first, and the raise then reaches above it.
    expect(handDropZone(bounds, true, 500, 50).top).toBe(50);
    // The wide hand never raises its band.
    expect(handDropZone(bounds, false, 80, 50).top).toBe(100);
  });

  it("keeps both tilted upper corners within the landscape peek budget", () => {
    const width = 100;
    const height = 140;
    const visible = 84;
    const projectedHalfHeight = (height / 2) * Math.cos(Math.PI / 15)
      + (width / 2) * Math.sin(Math.PI / 15);
    for (const rotation of [-12, 0, 12]) {
      const y = slimHandRestingY(height - visible, width, rotation);
      expect(y - height / 2 - (rotation === 0 ? height / 2 : projectedHalfHeight)).toBeCloseTo(-visible);
    }
  });

  it("keeps the portrait clearance instead of applying the landscape adjustment", () => {
    expect(slimHandRestingY(-32, 100, 12)).toBe(-32);
  });

  it("keeps resting cards lower than their hover position", () => {
    expect(HAND_FAN_RESTING_Y).toBeGreaterThan(HAND_FAN_HOVER_Y);
  });

  it("scales the complete vertical fan depth for compact-height screens", () => {
    const compactMetrics = handFanVerticalMetrics(true);
    const compactFan = handFanGeometry(8, "--hand-card-w", compactMetrics.arcScale);

    expect(compactMetrics.restingY).toBe(24);
    expect(compactMetrics.hoverY).toBe(19);
    expect(compactFan.arc(0)).toBeCloseTo(16);
  });
});

const cardRects = [
  { objectId: 1, left: 0, width: 100 },
  { objectId: 2, left: 100, width: 100 },
  { objectId: 3, left: 200, width: 100 },
];

const markerRects = [
  // centers: card1 (50,80), card2 (130,70), card3 (210,80)
  { objectId: 1, left: 0, width: 100, top: 10, height: 140 },
  { objectId: 2, left: 80, width: 100, top: 0, height: 140 },
  { objectId: 3, left: 160, width: 100, top: 10, height: 140 },
];

describe("computeHandInsertionMarker", () => {
  it("returns the midpoint of the two flanking cards' CENTERS for an interior slot", () => {
    // dragging id 2 -> remaining [card1 center (50,80), card3 center (210,80)];
    // slot 1 -> midpoint of the centers = (130, 80). Tilt-proof: centers, not edges.
    expect(computeHandInsertionMarker(markerRects, 1, 2)).toEqual({ x: 130, y: 80 });
  });

  it("extrapolates half a step BEFORE the first card's center for slot 0", () => {
    // remaining centers c0 (50,80), c1 (210,80); step = (160,0);
    // slot 0 -> c0 - step/2 = (50-80, 80-0) = (-30, 80). Follows the fan's spacing/arc.
    expect(computeHandInsertionMarker(markerRects, 0, 2)).toEqual({ x: -30, y: 80 });
  });

  it("extrapolates half a step AFTER the last card's center for the append slot", () => {
    // remaining centers c0 (50,80), cLast (210,80); step = (160,0);
    // append -> cLast + step/2 = (210+80, 80) = (290, 80).
    expect(computeHandInsertionMarker(markerRects, 2, 2)).toEqual({ x: 290, y: 80 });
  });

  it("carries the fan's vertical arc into the extrapolated edge point", () => {
    // Drag id 1: remaining c0=card2 (130,70), c1=card3 (210,80); step=(80,10).
    // append -> cLast(210,80) + step/2 (40,5) = (250, 85): the arc tilts the point down.
    expect(computeHandInsertionMarker(markerRects, 2, 1)).toEqual({ x: 250, y: 85 });
  });

  it("clamps an out-of-range slot to the append position", () => {
    expect(computeHandInsertionMarker(markerRects, 99, 2)).toEqual({ x: 290, y: 80 });
  });

  it("returns null when no cards remain after excluding the dragged card", () => {
    expect(
      computeHandInsertionMarker([{ objectId: 5, left: 0, width: 100, top: 0, height: 10 }], 0, 5),
    ).toBeNull();
  });

  it("returns the lone remaining card's center (no neighbor to extrapolate from)", () => {
    expect(computeHandInsertionMarker([{ objectId: 1, left: 40, width: 100 }, { objectId: 9, left: 0, width: 100 }], 0, 9))
      .toEqual({ x: 90, y: 0 });
  });
});

describe("computeGapPx", () => {
  it("opens a visible gap of exactly 2/3 the card width on top of the resting edge overlap", () => {
    // cardWidth 150, the two flanking cards overlap by 60px at rest. The total
    // displacement must cover the overlap AND open 2/3*150 = 100px of clear space.
    expect(computeGapPx(150, 60)).toBe(160);
  });

  it("equals just the visible gap when the cards do not overlap at rest", () => {
    expect(computeGapPx(150, 0)).toBe(100);
  });

  it("guarantees the post-displacement visible gap is 2/3 card width for any overlap", () => {
    // Rigid two-block model separates the flanking pair by exactly gapPx, so the
    // visible gap after sliding = gapPx - edgeOverlap. This must always be 2/3*w.
    for (const [w, overlap] of [[120, 30], [200, 170], [96, 81.6]] as const) {
      expect(computeGapPx(w, overlap) - overlap).toBeCloseTo(VISIBLE_GAP_FRACTION * w);
    }
  });

  it("exposes 2/3 as the visible-gap fraction", () => {
    expect(VISIBLE_GAP_FRACTION).toBeCloseTo(2 / 3);
  });
});

describe("computeFlankDisplacement", () => {
  it("returns 0 for every card when no insertion slot is active", () => {
    expect(computeFlankDisplacement(0, -1, 2, 32)).toBe(0);
    expect(computeFlankDisplacement(3, -1, 2, 32)).toBe(0);
  });

  it("returns 0 for the dragged card itself", () => {
    expect(computeFlankDisplacement(2, 1, 2, 32)).toBe(0);
  });

  it("shifts cards left of the boundary by -gap/2 and right by +gap/2 (rigid blocks)", () => {
    // handSize 5, dragging index 2, slot 2 -> remaining indices [0,1,(3->2),(4->3)],
    // boundary at remaining slot 2: handObjects 0,1 are left; 3,4 are right.
    expect(computeFlankDisplacement(0, 2, 2, 32)).toBe(-16);
    expect(computeFlankDisplacement(1, 2, 2, 32)).toBe(-16);
    expect(computeFlankDisplacement(3, 2, 2, 32)).toBe(16);
    expect(computeFlankDisplacement(4, 2, 2, 32)).toBe(16);
  });

  it("honors a custom gap width", () => {
    expect(computeFlankDisplacement(0, 1, 2, 40)).toBe(-20);
  });
});

describe("flankingHandIndices", () => {
  it("maps an interior slot to the two handObjects indices it sits between", () => {
    // handSize 5, dragging index 2, slot 2 -> remaining[1]=hand1, remaining[2]=hand3.
    expect(flankingHandIndices(2, 2, 5)).toEqual({ left: 1, right: 3 });
  });

  it("returns a null left at slot 0 (before all cards)", () => {
    expect(flankingHandIndices(0, 2, 5)).toEqual({ left: null, right: 0 });
  });

  it("returns a null right at the append slot", () => {
    expect(flankingHandIndices(4, 2, 5)).toEqual({ left: 4, right: null });
  });

  it("accounts for the dragged card shifting the remaining->handObjects mapping", () => {
    // dragging index 0 -> remaining are handObjects 1..4; remaining[1]=hand2, remaining[2]=hand3.
    expect(flankingHandIndices(2, 0, 5)).toEqual({ left: 2, right: 3 });
  });
});

describe("computeHandInsertionSlot", () => {
  it("returns the slot after the final remaining card", () => {
    expect(computeHandInsertionSlot(cardRects, 280, 1)).toBe(2);
  });

  it("returns the slot before the first remaining card", () => {
    expect(computeHandInsertionSlot(cardRects, 25, 3)).toBe(0);
  });

  it("returns middle insertion slots around remaining card centers", () => {
    expect(computeHandInsertionSlot(cardRects, 125, 3)).toBe(1);
  });
});

describe("computeReorderedHand", () => {
  const hand = [10, 20, 30, 40];

  it("moves a card to an earlier slot, preserving the rest in order", () => {
    // Move id 40 (index 3) to slot 1.
    expect(computeReorderedHand(hand, 40, 1, false)).toEqual([10, 40, 20, 30]);
  });

  it("moves a card to a later slot", () => {
    // Move id 10 (index 0) to slot 2.
    expect(computeReorderedHand(hand, 10, 2, false)).toEqual([20, 30, 10, 40]);
  });

  it("SUPPRESSES the reorder when sort/filter or a cast is active (data-corruption guard)", () => {
    // The invariant this PR exists to protect: a displayed slot index must never
    // be mapped onto `player.hand` while the display diverges from it. suppressed
    // => null regardless of how valid the move otherwise looks.
    expect(computeReorderedHand(hand, 40, 1, true)).toBeNull();
    expect(computeReorderedHand(hand, 10, 2, true)).toBeNull();
  });

  it("is a no-op (null) for an unknown slot, an unknown card, or a same-slot move", () => {
    expect(computeReorderedHand(hand, 40, null, false)).toBeNull();
    expect(computeReorderedHand(hand, 999, 1, false)).toBeNull();
    expect(computeReorderedHand(hand, 30, 2, false)).toBeNull(); // id 30 is already at index 2
  });

  it("does not mutate the input hand", () => {
    const input = [1, 2, 3];
    computeReorderedHand(input, 3, 0, false);
    expect(input).toEqual([1, 2, 3]);
  });
});

describe("isHandPermutation (issue #5913 — stale reorder guard)", () => {
  it("accepts a pure reordering of the same cards", () => {
    expect(isHandPermutation([3, 1, 2], [1, 2, 3])).toBe(true);
  });

  it("accepts an unchanged order and two empty hands", () => {
    expect(isHandPermutation([1, 2, 3], [1, 2, 3])).toBe(true);
    expect(isHandPermutation([], [])).toBe(true);
  });

  it("rejects an order computed before a card was drawn", () => {
    // The drag was set up against a 5-card hand; a draw landed mid-drag, so the
    // real hand is 6. Dispatching the stale 5-id order is exactly what made the
    // engine answer "expected 6 ids, got 5" and surface an error to the player.
    expect(isHandPermutation([1, 2, 3, 4, 5], [1, 2, 3, 4, 5, 6])).toBe(false);
  });

  it("rejects an order computed before a card left the hand", () => {
    expect(isHandPermutation([1, 2, 3], [1, 2])).toBe(false);
  });

  it("rejects a same-length order naming a card no longer in hand", () => {
    // Card 3 was cast and card 9 drawn during the drag: the count still matches,
    // so only a multiset comparison catches it.
    expect(isHandPermutation([1, 2, 3], [1, 2, 9])).toBe(false);
  });

  it("compares as a multiset, not a set", () => {
    expect(isHandPermutation([1, 1, 2], [1, 2, 2])).toBe(false);
    expect(isHandPermutation([1, 1, 2], [1, 2, 1])).toBe(true);
  });
});

describe("handHoldPatchGeometry", () => {
  const CARD_WIDTH = 137;
  const BAR_TOP = 700;
  const LAYER_LEFT = 100;
  type FanCardKind = "hand" | "wing" | "companion";
  const FAN_ATTRIBUTES: Record<FanCardKind, [string, string]> = {
    hand: ["data-hand-card", ""],
    wing: ["data-zone-fan-card", "Graveyard"],
    companion: ["data-fan-edge", ""],
  };

  afterEach(() => {
    document.body.replaceChildren();
  });

  function rect(left: number, top: number, width: number, height: number): DOMRect {
    return {
      bottom: top + height,
      height,
      left,
      right: left + width,
      top,
      width,
      x: left,
      y: top,
      toJSON: () => ({}),
    } as DOMRect;
  }

  /** Render the fan's layer > card shape with one entry per card, and return
   *  each card's hold patch as its left and width in that card's LAYER
   *  coordinates. Layers are as wide as the card plus its own negative fan
   *  margin, so a card's `offsetLeft` is that margin and the next layer starts
   *  where its exposed strip ends. The pointer rests in the middle of the
   *  strip unless a test asks for another offset from its left edge. */
  function buildFan(
    cards: Array<[marginLeft: string, kind: FanCardKind]>,
    fromStripLeft?: (strip: number) => number,
    leaving: number[] = [],
  ): Array<{ left: number; width: number }> {
    const bar = document.createElement("div");
    bar.setAttribute("data-player-bar-layout", "");
    bar.getBoundingClientRect = () => rect(0, BAR_TOP, 1500, 200);
    document.body.append(bar);

    const row = document.createElement("div");
    const layers: HTMLDivElement[] = [];
    let layerLeft = LAYER_LEFT;
    const fan = cards.map(([marginLeft, kind], index) => {
      const margin = Number.parseFloat(marginLeft) || 0;
      const strip = CARD_WIDTH
        + Math.min(0, index + 1 < cards.length ? Number.parseFloat(cards[index + 1][0]) || 0 : 0);
      const layer = document.createElement("div");
      if (leaving.includes(index)) layer.setAttribute("inert", "");
      const left = layerLeft;
      layerLeft += CARD_WIDTH + margin;
      layer.getBoundingClientRect = () => rect(left, 0, CARD_WIDTH + margin, 400);
      const card = document.createElement("div");
      card.setAttribute(...FAN_ATTRIBUTES[kind]);
      card.style.marginLeft = marginLeft;
      Object.defineProperty(card, "offsetWidth", { configurable: true, value: CARD_WIDTH });
      // jsdom lays nothing out: the card sits where its own fan margin puts it.
      Object.defineProperty(card, "offsetLeft", { configurable: true, value: margin });
      layer.append(card);
      row.append(layer);
      layers.push(layer);
      return { card, margin, strip, left };
    });
    document.body.append(row);
    return layers.map((layer, index) => {
      const { card, margin, strip, left } = fan[index];
      const offset = fromStripLeft ? fromStripLeft(strip) : strip / 2;
      const patch = handHoldPatchGeometry(
        layer,
        { x: left + margin + offset, y: BAR_TOP - 10 },
        card,
      )!;
      return { left: Number(patch.left), width: Number(patch.width) };
    });
  }

  it("covers a first card's own exposed strip, not the neighbour that covers it", () => {
    // The first card has margin 0: the second card's -77px margin is the only
    // part of it left visible. A pointer-centred patch there swallowed the
    // second card's click and drag.
    expect(buildFan([["0px", "hand"], ["-77px", "hand"]])[0]).toEqual({ left: 0, width: 60 });
  });

  it("keeps the whole card for a lone card or a fan that does not overlap", () => {
    expect(buildFan([["0px", "hand"]])).toEqual([{ left: 0, width: CARD_WIDTH }]);
    expect(buildFan([["0px", "hand"], ["0px", "hand"]])).toEqual([
      { left: 0, width: CARD_WIDTH },
      { left: 0, width: CARD_WIDTH },
    ]);
  });

  it("gives a last card the whole card even when its own fan margin is negative", () => {
    // Nothing covers the last card: its own margin says where it starts, not
    // how much of it is left showing.
    expect(buildFan([["-77px", "hand"], ["-77px", "hand"]])).toEqual([
      { left: -77, width: 60 },
      { left: -77, width: CARD_WIDTH },
    ]);
  });

  it("keeps the whole card while the only card after it is leaving", () => {
    expect(buildFan([["0px", "hand"], ["-77px", "hand"]], undefined, [1])[0]).toEqual({ left: 0, width: CARD_WIDTH });
  });

  it("looks past a leaving card to the next one that covers", () => {
    expect(buildFan([["0px", "hand"], ["-77px", "hand"], ["-130px", "hand"]], () => 3.5, [1])[0])
      .toEqual({ left: 0, width: 7 });
  });

  it("reads the next wing or companion as the covering card", () => {
    expect(buildFan([["0px", "hand"], ["-77px", "wing"], ["-77px", "companion"]])).toEqual([
      { left: 0, width: 60 },
      { left: -77, width: 60 },
      { left: -77, width: CARD_WIDTH },
    ]);
    expect(buildFan([["0px", "companion"]])).toEqual([{ left: 0, width: CARD_WIDTH }]);
  });

  it("keeps a strip narrower than the old 24px floor", () => {
    expect(buildFan([["0px", "hand"], ["-130px", "hand"]])[0]).toEqual({ left: 0, width: 7 });
  });

  it("ends the patch where the next card's resting strip begins", () => {
    // Five pixels inside the right edge of the strip: no widening, so the
    // patch stops exactly on the boundary a press has to cross to reach the
    // neighbour's strip.
    const [inside] = buildFan([["0px", "hand"], ["-77px", "hand"]], (strip) => strip - 5);
    expect(inside.left + inside.width).toBe(60);
    // On the very edge the patch widens just enough to hold the pointer, which
    // may reach 2px past its own strip and no further.
    const [edge] = buildFan([["0px", "hand"], ["-77px", "hand"]], (strip) => strip - 0.5);
    expect(edge.left + edge.width).toBeGreaterThan(60);
    expect(edge.left + edge.width).toBeLessThanOrEqual(62);
  });
});
