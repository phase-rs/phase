import { describe, expect, it } from "vitest";

import { choosePlateSpot, PLATE_GAP_PX } from "../railPlateSpot.ts";

const box = (left: number, top: number, width: number, height: number) =>
  ({ left, top, right: left + width, bottom: top + height });
const plate = [box(100, 100, 90, 40)];

describe("choosePlateSpot", () => {
  it("stays where it is clear of the battlefield and the hand", () => {
    expect(choosePlateSpot(plate, [box(300, 100, 50, 40)], [box(0, 200, 500, 80)], 0)).toEqual({ left: 0, up: 0, scale: 1 });
  });

  it("moves off a hand card into a gap clear of both", () => {
    const spot = choosePlateSpot(plate, [], [box(170, 120, 80, 100)], 0)!;
    expect(spot).toEqual({ left: 190 - (170 - PLATE_GAP_PX), up: 0, scale: 1 });
  });

  it("lifts above the hand where no gap at its height clears both", () => {
    // A card to the left and the hand to the right leave no room at this height.
    const cards = [box(0, 130, 120, 10)];
    const hand = [box(150, 130, 200, 100)];
    expect(choosePlateSpot(plate, cards, hand, 0)).toEqual({ left: 0, up: 10, scale: 1 });
  });

  it("takes a smaller lift that clears the hand card in the way when the highest one is blocked", () => {
    const hand = [box(0, 120, 100, 100), box(170, 130, 80, 100)];
    // Lifting over the tallest hand card would run into this battlefield card.
    expect(choosePlateSpot(plate, [box(80, 50, 130, 35)], hand, 0)).toEqual({ left: 0, up: 10, scale: 1 });
  });

  it("finds a lift between two hand cards' tops that only a battlefield card's edge marks", () => {
    const hand = [box(0, 120, 99, 100), box(55, 130, 100, 100)];
    const cards = [box(80, 50, 130, 35), box(135, 129, 80, 16)];
    // Over the lower hand card is still on one battlefield card; over the taller one is on the other.
    expect(choosePlateSpot(plate, cards, hand, 0)).toEqual({ left: 0, up: 11, scale: 1 });
  });

  it("falls back to clearing the battlefield alone where nothing clears both", () => {
    // Cards right down to the hand: every spot clear of them lies on the hand.
    const cards = [box(0, 40, 80, 100), box(250, 40, 80, 100), box(80, 40, 170, 80)];
    const hand = [box(0, 125, 400, 100)];
    const low = [box(100, 122, 90, 40)];
    expect(choosePlateSpot(low, cards, hand, 0)).toEqual({ left: 0, up: 0, scale: 1 });
  });

  it("can use space beyond the last card when the rail is below the board", () => {
    const cards = [box(0, 100, 170, 40)];
    expect(choosePlateSpot(plate, cards, [], 0, { top: 0, right: 300 }))
      .toEqual({ left: -72, up: 0, scale: 1 });
  });

  it("lifts an empty-hand portrait plate only within its own seat", () => {
    const cards = [box(0, 120, 300, 40)];
    expect(choosePlateSpot(plate, cards, [], 0, { top: 80, right: 300 }))
      .toEqual({ left: 0, up: 20, scale: 1 });
    expect(choosePlateSpot(plate, cards, [], 0, { top: 81, right: 300 })).toBeNull();
  });

  it("can lift within the portrait seat when a lower hand is already clear", () => {
    const cards = [box(0, 120, 300, 40)];
    expect(choosePlateSpot(plate, cards, [box(50, 150, 90, 100)], 0, { top: 80, right: 300 }))
      .toEqual({ left: 0, up: 20, scale: 1 });
  });

  it("reports no spot when the battlefield itself leaves none", () => {
    expect(choosePlateSpot(plate, [box(0, 90, 400, 60)], [box(0, 200, 400, 100)], 0)).toBeNull();
  });
});
