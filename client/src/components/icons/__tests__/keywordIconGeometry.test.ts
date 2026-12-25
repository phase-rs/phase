import { describe, expect, it } from "vitest";

import {
  KEYWORD_QUALITY_ART,
  KEYWORD_QUALITY_BASE_SHAPES,
  KEYWORD_QUALITY_CENTER,
  keywordQualitySymbolOffset,
  type KeywordQuality,
  type KeywordQualityArt,
} from "../keywordQualityArt";
import { MARKER_ART, type MarkerArt } from "../markerArt";

interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
  cx: number;
  cy: number;
}

/**
 * Exact path bounding box for the absolute SVG commands used by the art
 * records (M, L, H, V, C, S, Q, A, Z). Curve extrema are solved analytically
 * and arcs are converted to their centre parameterisation.
 */
function pathBBox(d: string, visit?: (px: number, py: number) => void): Box {
  const tokens = d.match(/[a-zA-Z]|[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?/g) ?? [];
  let i = 0;
  let cmd = "";
  let x = 0, y = 0, startX = 0, startY = 0;
  let prevCmd = "";
  let controlX = 0, controlY = 0;
  let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;

  const num = () => Number(tokens[i++]);
  const add = (px: number, py: number) => {
    visit?.(px, py);
    minX = Math.min(minX, px);
    maxX = Math.max(maxX, px);
    minY = Math.min(minY, py);
    maxY = Math.max(maxY, py);
  };
  const addExtremeX = (value: number) => { minX = Math.min(minX, value); maxX = Math.max(maxX, value); };
  const addExtremeY = (value: number) => { minY = Math.min(minY, value); maxY = Math.max(maxY, value); };
  const cubicAt = (t: number, p0: number, p1: number, p2: number, p3: number) => {
    const mt = 1 - t;
    return mt * mt * mt * p0 + 3 * mt * mt * t * p1 + 3 * mt * t * t * p2 + t * t * t * p3;
  };
  const addCubic = (x0: number, y0: number, x1: number, y1: number, x2: number, y2: number, x3: number, y3: number) => {
    add(x3, y3);
    for (let k = 1; visit && k < 100; k++) visit(cubicAt(k / 100, x0, x1, x2, x3), cubicAt(k / 100, y0, y1, y2, y3));
    const axes: [number, number, number, number, (v: number) => void][] = [
      [x0, x1, x2, x3, addExtremeX],
      [y0, y1, y2, y3, addExtremeY],
    ];
    for (const [p0, p1, p2, p3, addValue] of axes) {
      const a = -p0 + 3 * p1 - 3 * p2 + p3;
      const b = 2 * (p0 - 2 * p1 + p2);
      const c = p1 - p0;
      const roots: number[] = [];
      if (Math.abs(a) < 1e-12) {
        if (Math.abs(b) > 1e-12) roots.push(-c / b);
      } else {
        const disc = b * b - 4 * a * c;
        if (disc >= 0) {
          const sq = Math.sqrt(disc);
          roots.push((-b + sq) / (2 * a), (-b - sq) / (2 * a));
        }
      }
      for (const t of roots) {
        if (t > 0 && t < 1) addValue(cubicAt(t, p0, p1, p2, p3));
      }
    }
  };
  const addQuadratic = (x0: number, y0: number, x1: number, y1: number, x2: number, y2: number) => {
    add(x2, y2);
    for (let k = 1; visit && k < 100; k++) {
      const t = k / 100, mt = 1 - t;
      visit(mt * mt * x0 + 2 * mt * t * x1 + t * t * x2, mt * mt * y0 + 2 * mt * t * y1 + t * t * y2);
    }
    const axes: [number, number, number, (v: number) => void][] = [
      [x0, x1, x2, addExtremeX],
      [y0, y1, y2, addExtremeY],
    ];
    for (const [p0, p1, p2, addValue] of axes) {
      const denom = p0 - 2 * p1 + p2;
      if (Math.abs(denom) > 1e-12) {
        const t = (p0 - p1) / denom;
        if (t > 0 && t < 1) {
          const mt = 1 - t;
          addValue(mt * mt * p0 + 2 * mt * t * p1 + t * t * p2);
        }
      }
    }
  };
  const addArc = (x1: number, y1: number, rxIn: number, ryIn: number, phiDeg: number, largeArc: number, sweep: number, x2: number, y2: number) => {
    if (rxIn === 0 || ryIn === 0) {
      add(x2, y2);
      return;
    }
    let rx = Math.abs(rxIn);
    let ry = Math.abs(ryIn);
    const phi = (phiDeg * Math.PI) / 180;
    const cosP = Math.cos(phi);
    const sinP = Math.sin(phi);
    const dx = (x1 - x2) / 2;
    const dy = (y1 - y2) / 2;
    const x1p = cosP * dx + sinP * dy;
    const y1p = -sinP * dx + cosP * dy;
    const lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if (lambda > 1) {
      const factor = Math.sqrt(lambda);
      rx *= factor;
      ry *= factor;
    }
    const numerator = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    const denominator = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    const coef = (largeArc === sweep ? -1 : 1) * Math.sqrt(Math.max(0, numerator / denominator));
    const cxp = coef * ((rx * y1p) / ry);
    const cyp = coef * (-(ry * x1p) / rx);
    const cx = cosP * cxp - sinP * cyp + (x1 + x2) / 2;
    const cy = sinP * cxp + cosP * cyp + (y1 + y2) / 2;
    const vectorAngle = (ux: number, uy: number, vx: number, vy: number) => {
      const dot = ux * vx + uy * vy;
      const lengths = Math.hypot(ux, uy) * Math.hypot(vx, vy);
      const angle = Math.acos(Math.max(-1, Math.min(1, dot / lengths)));
      return ux * vy - uy * vx < 0 ? -angle : angle;
    };
    const ux = (x1p - cxp) / rx;
    const uy = (y1p - cyp) / ry;
    const vx = (-x1p - cxp) / rx;
    const vy = (-y1p - cyp) / ry;
    const theta1 = vectorAngle(1, 0, ux, uy);
    let delta = vectorAngle(ux, uy, vx, vy);
    if (!sweep && delta > 0) delta -= 2 * Math.PI;
    if (sweep && delta < 0) delta += 2 * Math.PI;
    const end = theta1 + delta;
    for (let k = 1; visit && k < 100; k++) {
      const t = theta1 + (delta * k) / 100;
      visit(cx + rx * cosP * Math.cos(t) - ry * sinP * Math.sin(t), cy + rx * sinP * Math.cos(t) + ry * cosP * Math.sin(t));
    }
    const tx = Math.atan2(-ry * sinP, rx * cosP);
    const ty = Math.atan2(ry * cosP, rx * sinP);
    for (const base of [tx, tx + Math.PI, ty, ty + Math.PI]) {
      const nearby = Math.ceil((Math.min(theta1, end) - base) / (2 * Math.PI));
      for (let n = nearby - 1; n <= nearby + 2; n++) {
        const t = base + n * 2 * Math.PI;
        const inside = delta >= 0
          ? t >= theta1 - 1e-12 && t <= end + 1e-12
          : t <= theta1 + 1e-12 && t >= end - 1e-12;
        if (inside) {
          add(cx + rx * cosP * Math.cos(t) - ry * sinP * Math.sin(t), cy + rx * sinP * Math.cos(t) + ry * cosP * Math.sin(t));
        }
      }
    }
    add(x2, y2);
  };

  while (i < tokens.length) {
    if (/[a-zA-Z]/.test(tokens[i])) cmd = tokens[i++];
    switch (cmd) {
      case "M":
        x = num(); y = num(); startX = x; startY = y; add(x, y); cmd = "L"; break;
      case "L":
        x = num(); y = num(); add(x, y); break;
      case "H":
        x = num(); add(x, y); break;
      case "V":
        y = num(); add(x, y); break;
      case "C": {
        const x1 = num(), y1 = num(), x2 = num(), y2 = num(), x3 = num(), y3 = num();
        addCubic(x, y, x1, y1, x2, y2, x3, y3);
        controlX = x2; controlY = y2; x = x3; y = y3; break;
      }
      case "S": {
        const x2 = num(), y2 = num(), x3 = num(), y3 = num();
        const reflected = prevCmd === "C" || prevCmd === "S";
        const x1 = reflected ? 2 * x - controlX : x;
        const y1 = reflected ? 2 * y - controlY : y;
        addCubic(x, y, x1, y1, x2, y2, x3, y3);
        controlX = x2; controlY = y2; x = x3; y = y3; break;
      }
      case "Q": {
        const x1 = num(), y1 = num(), x2 = num(), y2 = num();
        addQuadratic(x, y, x1, y1, x2, y2);
        x = x2; y = y2; break;
      }
      case "A": {
        const rx = num(), ry = num(), rotation = num(), largeArc = num(), sweep = num(), x2 = num(), y2 = num();
        addArc(x, y, rx, ry, rotation, largeArc, sweep, x2, y2);
        x = x2; y = y2; break;
      }
      case "Z":
        x = startX; y = startY; break;
      default:
        throw new Error(`unsupported path command ${cmd} in ${d}`);
    }
    prevCmd = cmd;
  }
  if (!Number.isFinite(minX)) throw new Error(`path has no points: ${d}`);
  return { x: minX, y: minY, width: maxX - minX, height: maxY - minY, cx: (minX + maxX) / 2, cy: (minY + maxY) / 2 };
}

const ART_CENTRE = 12;

/** Distance from the art centre to a point after it is moved, along both axes together. */
function movedReach(x: number, y: number, move?: { x: number; y: number }) {
  return Math.abs(x + (move?.x ?? 0) - ART_CENTRE) + Math.abs(y + (move?.y ?? 0) - ART_CENTRE);
}

describe("keyword icon art centring", () => {
  it("centres every plain drawing and both quality outlines on the 24-unit art centre", () => {
    const failures: string[] = [];
    const markerArt: Record<string, MarkerArt> = MARKER_ART;
    for (const [name, art] of Object.entries(markerArt)) {
      const box = pathBBox(art.path);
      const dx = box.cx + (art.offset?.x ?? 0) - ART_CENTRE;
      const dy = box.cy + (art.offset?.y ?? 0) - ART_CENTRE;
      if (Math.abs(dx) > 0.1) failures.push(`marker:${name}: x offset ${dx.toFixed(3)}`);
      if (Math.abs(dy) > 0.1) failures.push(`marker:${name}: y offset ${dy.toFixed(3)}`);
    }
    for (const [name, path] of Object.entries(KEYWORD_QUALITY_BASE_SHAPES)) {
      const box = pathBBox(path);
      if (Math.abs(box.cx - ART_CENTRE) > 0.1 || Math.abs(box.cy - ART_CENTRE) > 0.1) {
        failures.push(`base:${name}: centre (${box.cx.toFixed(3)}, ${box.cy.toFixed(3)})`);
      }
    }
    expect(failures).toEqual([]);
  });

  it("centres every quality symbol: a little high in the shield, on the middle of the hexagon", () => {
    // The person stands left of centre because of the small star beside it. The three dots of
    // "several" balance by weight: one above, two below.
    const offCentre: Partial<Record<KeywordQuality, { x: number; shieldY: number; hexagonY: number }>> = {
      ChosenPlayer: { x: 13.3, shieldY: 11.3, hexagonY: 12 },
      Several: { x: 12, shieldY: 10.7, hexagonY: 10.7 },
    };
    const failures: string[] = [];
    for (const quality of Object.keys(KEYWORD_QUALITY_ART) as KeywordQuality[]) {
      const art: KeywordQualityArt = KEYWORD_QUALITY_ART[quality];
      const box = pathBBox(art.disc ? `${art.path} ${art.disc}` : art.path);
      const scale = art.scale ?? 1;
      const x = KEYWORD_QUALITY_CENTER.x + (box.cx - KEYWORD_QUALITY_CENTER.x) * scale;
      const y = KEYWORD_QUALITY_CENTER.y + (box.cy - KEYWORD_QUALITY_CENTER.y) * scale;
      const wanted = offCentre[quality] ?? { x: ART_CENTRE, shieldY: 11.3, hexagonY: ART_CENTRE };
      for (const [shape, wantedY] of [["Protection", wanted.shieldY], ["HexproofFrom", wanted.hexagonY]] as const) {
        const offset = keywordQualitySymbolOffset(shape, quality);
        if (Math.abs(x + offset.x - wanted.x) > 0.35 || Math.abs(y + offset.y - wantedY) > 0.2) {
          failures.push(`${shape}:${quality}: centre (${(x + offset.x).toFixed(2)}, ${(y + offset.y).toFixed(2)}), expected (${wanted.x}, ${wantedY})`);
        }
      }
    }
    expect(failures).toEqual([]);
  });

  it("keeps every plain drawing in the granted diamond within the reach it had uncentred", () => {
    // The gold line's inner edge is 14.98 art units from the middle: a drawing may reach
    // no farther, nor farther than it reached without any offset.
    const failures: string[] = [];
    for (const [name, art] of Object.entries(MARKER_ART as Record<string, MarkerArt>)) {
      const move = art.diamondOffset ?? art.offset;
      let uncentred = 0, ordinary = 0, diamond = 0;
      pathBBox(art.path, (x, y) => {
        uncentred = Math.max(uncentred, movedReach(x, y));
        ordinary = Math.max(ordinary, movedReach(x, y, art.offset));
        diamond = Math.max(diamond, movedReach(x, y, move));
      });
      const limit = Math.max(14.98, uncentred);
      // The chosen moves sit on the 0.01 allowance, so leave room for floating-point rounding.
      const bound = limit + 0.01 + 1e-9;
      if (diamond > bound) {
        failures.push(`${name}: diamond reaches ${diamond.toFixed(4)}, limit ${limit.toFixed(4)}`);
      }
      if (art.diamondOffset !== undefined && ordinary <= bound) {
        failures.push(`${name}: has a diamond move although its ordinary move stays within ${limit.toFixed(4)}`);
      }
    }
    expect(failures).toEqual([]);
  });
});
