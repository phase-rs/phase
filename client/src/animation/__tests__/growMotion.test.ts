import { describe, expect, it } from "vitest";

import {
  type GrowFrame,
  growFrame,
  NAME_SWAP,
  PT,
  PT_SWAP,
  TEXT,
  TEXT_GONE_AT,
  type TileGeometry,
} from "../growMotion.ts";

const TILE = {
  width: 100,
  height: 80,
  art: { x: 6, y: 18, w: 88, h: 56 },
  artRadius: 8,
  name: { x: 8, y: 5, w: 70, h: 12, fontPx: 12 },
  pt: { x: 76, y: 64, w: 18, h: 12 },
  icon: { x: 6, y: 7, w: 10, h: 10 },
} satisfies TileGeometry;

const FROM = { w: 63, h: 88 };
const TO_WIDTH = 100;

function frameAt(t: number, tile: TileGeometry = TILE, pips = 3): GrowFrame {
  return growFrame(tile, { t, progress: t ** 1.6, from: FROM, toWidth: TO_WIDTH }, pips);
}

const TIMES = [...new Set([
  ...Array.from({ length: 241 }, (_, index) => index / 240),
  PT_SWAP,
  NAME_SWAP,
])].sort((a, b) => a - b);

describe("growFrame", () => {
  it("fades the printed text before the closing edge reaches it", () => {
    expect(frameAt(TEXT_GONE_AT).textFade).toBe(1);
    const textBottom = TEXT.y + TEXT.h;
    const tolerance = 0.005;
    for (const t of TIMES.filter((time) => time <= TEXT_GONE_AT)) {
      const frame = frameAt(t);
      expect(frame.card.inset[2]).toBeLessThan((1 - textBottom + tolerance) * frame.card.h);
    }
  });

  it("only moves the closing bottom edge up", () => {
    const bottomEdge = (frame: GrowFrame) => 1 - frame.card.inset[2] / frame.card.h;
    let previous = bottomEdge(frameAt(TIMES[0]));
    expect(previous).toBeCloseTo(1, 6);
    for (const t of TIMES.slice(1)) {
      const current = bottomEdge(frameAt(t));
      expect(current).toBeLessThanOrEqual(previous + 1e-9);
      previous = current;
    }
    expect(previous).toBeLessThan(1);
  });

  it("swaps the name once at NAME_SWAP and keeps the card opaque until then", () => {
    for (const t of TIMES) {
      const frame = frameAt(t);
      expect(frame.card.opacity).toBe(t < NAME_SWAP ? 1 : 0);
      const title = frame.title;
      if (!title) throw new Error("the tile has a name");
      const shown = [title.opacity, frame.tileNameOpacity].filter((opacity) => opacity === 1);
      expect(shown).toHaveLength(1);
    }
  });

  it("keeps the visible name bar inside the visible card", () => {
    for (const t of TIMES) {
      const frame = frameAt(t);
      const title = frame.title;
      if (!title) throw new Error("the tile has a name");
      const cardLeft = frame.card.x + frame.card.inset[3];
      const cardRight = frame.card.x + frame.card.w - frame.card.inset[1];
      const nameLeft = title.at.x + title.inset[3];
      const nameRight = title.at.x + title.at.w - title.inset[1];
      expect(nameRight - nameLeft).toBeGreaterThan(0);
      expect(nameLeft).toBeGreaterThanOrEqual(cardLeft - 1e-6);
      expect(nameRight).toBeLessThanOrEqual(cardRight + 1e-6);
      expect(nameRight - nameLeft).toBeLessThanOrEqual(cardRight - cardLeft + 1e-6);
    }
  });

  it("swaps the PT badge at PT_SWAP and cuts the printed PT with it", () => {
    for (const t of TIMES) {
      const frame = frameAt(t);
      if (t < PT_SWAP) {
        expect(frame.pt?.opacity).toBe(0);
        expect(frame.card.ptCut).toBe(false);
      } else {
        expect(frame.pt?.opacity).toBe(1);
        expect(frame.card.ptCut).toBe(true);
      }
    }
  });

  it("never cuts the PT of a land", () => {
    const land: TileGeometry = { ...TILE, pt: null };
    for (const t of TIMES) {
      const frame = frameAt(t, land, 0);
      expect(frame.pt).toBeNull();
      expect(frame.card.ptCut).toBe(false);
    }
  });

  it("starts the PT badge centred on the printed box and lands it on the tile's own box", () => {
    const start = frameAt(0);
    const startPt = start.pt;
    if (!startPt) throw new Error("the tile has a PT badge");
    const printedX = start.card.x + (PT.x + PT.w / 2) * start.card.w;
    const printedY = start.card.y + (PT.y + PT.h / 2) * start.card.h;
    expect(startPt.x + (TILE.pt.x + TILE.pt.w / 2) * startPt.scale).toBeCloseTo(printedX, 6);
    expect(startPt.y + (TILE.pt.y + TILE.pt.h / 2) * startPt.scale).toBeCloseTo(printedY, 6);

    const end = frameAt(1);
    const endPt = end.pt;
    if (!endPt) throw new Error("the tile has a PT badge");
    const k = TO_WIDTH / TILE.width;
    const around = { x: end.art.x - TILE.art.x * k, y: end.art.y - TILE.art.y * k };
    const badge = {
      x: endPt.x + TILE.pt.x * endPt.scale,
      y: endPt.y + TILE.pt.y * endPt.scale,
      w: TILE.pt.w * endPt.scale,
      h: TILE.pt.h * endPt.scale,
    };
    expect(badge.x).toBeCloseTo(around.x + TILE.pt.x * k, 6);
    expect(badge.y).toBeCloseTo(around.y + TILE.pt.y * k, 6);
    expect(badge.w).toBeCloseTo(TILE.pt.w * k, 6);
    expect(badge.h).toBeCloseTo(TILE.pt.h * k, 6);
  });

  it("lands the art on the tile's art box and brings the icon in", () => {
    const frame = frameAt(1);
    const k = TO_WIDTH / TILE.width;
    expect(frame.art.x).toBeCloseTo((TILE.art.x - TILE.width / 2) * k, 6);
    expect(frame.art.y).toBeCloseTo((TILE.art.y - TILE.height / 2) * k, 6);
    expect(frame.art.w).toBeCloseTo(TILE.art.w * k, 6);
    expect(frame.art.h).toBeCloseTo(TILE.art.h * k, 6);
    expect(frame.art.radius).toBeCloseTo(TILE.artRadius * k, 6);
    expect(frameAt(0).icon?.opacity).toBe(0);
    expect(frame.icon?.opacity).toBe(1);
  });

  it("returns no title, PT or icon when the tile has none", () => {
    const bare: TileGeometry = { ...TILE, name: null, pt: null, icon: null };
    for (const t of [0, 0.5, 1]) {
      const frame = frameAt(t, bare, 2);
      expect(frame.title).toBeNull();
      expect(frame.pt).toBeNull();
      expect(frame.icon).toBeNull();
    }
  });

  it("hides the cost plate when the card has no pips", () => {
    expect(frameAt(0.5, TILE, 0).title?.costPlate.opacity).toBe(0);
    expect(frameAt(0.5, TILE, 2).title?.costPlate.opacity).toBe(1);
  });
});
