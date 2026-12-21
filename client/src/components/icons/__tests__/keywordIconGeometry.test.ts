import { describe, expect, it } from "vitest";

import {
  KEYWORD_QUALITY_ART,
  KEYWORD_QUALITY_BASE_SHAPES,
  isKeywordQualityStroked,
  keywordQualityDiamondScale,
  keywordQualitySymbolOffset,
  type KeywordQuality,
  type KeywordQualityShape,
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
function pathBBox(d: string): Box {
  const tokens = d.match(/[a-zA-Z]|[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?/g) ?? [];
  let i = 0;
  let cmd = "";
  let x = 0, y = 0, startX = 0, startY = 0;
  let prevCmd = "";
  let controlX = 0, controlY = 0;
  let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;

  const num = () => Number(tokens[i++]);
  const add = (px: number, py: number) => {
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

interface Point {
  x: number;
  y: number;
}

/** On-curve segment endpoints from a path: the shape's corners. */
function pathCorners(d: string): Point[] {
  const tokens = d.match(/[a-zA-Z]|[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?/g) ?? [];
  const points: Point[] = [];
  let i = 0;
  let cmd = "";
  let x = 0, y = 0;
  const num = () => Number(tokens[i++]);
  while (i < tokens.length) {
    if (/[a-zA-Z]/.test(tokens[i])) cmd = tokens[i++];
    switch (cmd) {
      case "M":
      case "L":
        x = num(); y = num(); points.push({ x, y }); break;
      case "H":
        x = num(); points.push({ x, y }); break;
      case "V":
        y = num(); points.push({ x, y }); break;
      case "Q":
        num(); num(); x = num(); y = num(); points.push({ x, y }); break;
      case "Z":
        break;
      default:
        throw new Error(`corner helper does not support ${cmd}`);
    }
  }
  return points;
}

const ART_CENTRE = 12;
const MARKER_CENTRE = 16;
const ICON_SCALE = 21.76 / 24;
const BOARD_MARKER_PX = 22;
const DIAMOND_GAP_CSS_PX = 0.5;
const MONOCHROME_STROKE_WIDTH = 2.4;
const BLACK_STROKE_WIDTH = 1.8;

/** Signed distance from an interior point to the inner edge of the 2-unit gold diamond stroke. */
function diamondInnerDistance(px: number, py: number): number {
  const root2 = Math.SQRT2;
  return Math.min(
    (px + py - (17 + root2)) / root2,
    (15 - root2 - (px - py)) / root2,
    (47 - root2 - (px + py)) / root2,
    (px - py + 15 - root2) / root2,
  );
}

/** Smallest gap in CSS px between a shape's corners and the gold inner edge at a marker size. */
function diamondGapCss(shape: KeywordQualityShape, scale: number, strokeWidth: number, markerPx: number): number {
  const strokeRadius = scale * ICON_SCALE * (strokeWidth / 2);
  let minimum = Infinity;
  for (const corner of pathCorners(KEYWORD_QUALITY_BASE_SHAPES[shape])) {
    const markerX = MARKER_CENTRE + (corner.x - ART_CENTRE) * ICON_SCALE;
    const markerY = MARKER_CENTRE + (corner.y - ART_CENTRE) * ICON_SCALE;
    const scaledX = MARKER_CENTRE + (markerX - MARKER_CENTRE) * scale;
    const scaledY = MARKER_CENTRE + (markerY - MARKER_CENTRE) * scale;
    minimum = Math.min(minimum, diamondInnerDistance(scaledX, scaledY) - strokeRadius);
  }
  return (minimum * markerPx) / 32;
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

  it("keeps shield symbols where the approved drawing has them and centres hexagon symbols on the box", () => {
    const failures: string[] = [];
    for (const quality of Object.keys(KEYWORD_QUALITY_ART) as KeywordQuality[]) {
      const shield = keywordQualitySymbolOffset("Protection", quality);
      if (shield.x !== 0 || shield.y !== 0) {
        failures.push(`shield:${quality}: offset (${shield.x}, ${shield.y})`);
      }
      const hexagon = keywordQualitySymbolOffset("HexproofFrom", quality);
      const expectedY = quality === "Several" ? 0 : 0.7;
      if (hexagon.x !== 0 || Math.abs(hexagon.y - expectedY) > 1e-9) {
        failures.push(`hexagon:${quality}: offset (${hexagon.x}, ${hexagon.y}), expected (0, ${expectedY})`);
      }
    }
    expect(failures).toEqual([]);
  });

  it("keeps G = 0.5 CSS px between every quality outline corner and the gold diamond at the 22 px marker", () => {
    expect(isKeywordQualityStroked("Red")).toBe(false);
    expect(isKeywordQualityStroked("Black")).toBe(true);
    expect(isKeywordQualityStroked("Artifact")).toBe(true);
    const failures: string[] = [];
    for (const shape of Object.keys(KEYWORD_QUALITY_BASE_SHAPES) as KeywordQualityShape[]) {
      const plainScale = keywordQualityDiamondScale(shape, false);
      const strokedScale = keywordQualityDiamondScale(shape, true);
      const checks: { label: string; scale: number; strokeWidth: number; tight: boolean }[] = [
        { label: "plain", scale: plainScale, strokeWidth: 0, tight: shape === "Protection" },
        { label: "stroked", scale: strokedScale, strokeWidth: MONOCHROME_STROKE_WIDTH, tight: true },
      ];
      if (shape === "Protection") {
        checks.push({ label: "black", scale: strokedScale, strokeWidth: BLACK_STROKE_WIDTH, tight: false });
      }
      for (const check of checks) {
        const gap = diamondGapCss(shape, check.scale, check.strokeWidth, BOARD_MARKER_PX);
        if (gap < DIAMOND_GAP_CSS_PX - 0.001) {
          failures.push(`${shape} ${check.label}: gap ${gap.toFixed(4)} CSS px at ${BOARD_MARKER_PX}px`);
        }
        if (check.tight && gap > DIAMOND_GAP_CSS_PX + 0.001) {
          failures.push(`${shape} ${check.label}: gap ${gap.toFixed(4)} CSS px exceeds the G = 0.5 limit`);
        }
      }
    }
    expect(failures).toEqual([]);
  });
});
