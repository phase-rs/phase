/** What a board tile paints, as shapes on screen that a moving card passes behind. */
import { tileAngle, type TileBox } from "./tilePose.ts";

/** Set on what holds an attached tile while its copy is on its way; see `index.css`. */
export const ARRIVING_ATTRIBUTE = "data-attach-arriving";
/** The tile's corner, before the board's scale. */
const TILE_RADIUS = 6;

/** A rounded box the card passes behind. */
export interface Shape extends TileBox {
  radius: number;
}

/** A convex outline, its points clockwise on screen. */
export type Polygon = [number, number][];

/** A rounded box as a polygon, each corner in `CORNER_STEPS` straight pieces. */
const CORNER_STEPS = 4;
const CORNERS = [[1, -1, -90], [1, 1, 0], [-1, 1, 90], [-1, -1, 180]];
export function polygonOf({ x, y, w, h, angleDeg, radius }: Shape): Polygon {
  const angle = (angleDeg * Math.PI) / 180;
  const cos = Math.cos(angle);
  const sin = Math.sin(angle);
  const r = Math.min(radius, w / 2, h / 2);
  const polygon: Polygon = [];
  for (const [sx, sy, from] of CORNERS) {
    for (let step = 0; step <= CORNER_STEPS; step++) {
      const turn = ((from + (90 * step) / CORNER_STEPS) * Math.PI) / 180;
      const dx = sx * (w / 2 - r) + r * Math.cos(turn);
      const dy = sy * (h / 2 - r) + r * Math.sin(turn);
      polygon.push([x + dx * cos - dy * sin, y + dx * sin + dy * cos]);
    }
  }
  return polygon;
}

/** Something of a card's that paints outside its tile's box. */
export interface TilePart {
  element: Element;
  /** How far its solid outline or ring paints beyond it, and its corner, in its own pixels. */
  reach: number;
  radius: number;
}

/** A rounded rectangle turned about its centre, as SVG path data. */
export function roundedBoxPath({ x, y, w, h, angleDeg, radius }: Shape): string {
  const angle = (angleDeg * Math.PI) / 180;
  const cos = Math.cos(angle);
  const sin = Math.sin(angle);
  const point = (dx: number, dy: number) => `${x + dx * cos - dy * sin} ${y + dx * sin + dy * cos}`;
  const [right, bottom] = [w / 2, h / 2];
  const r = Math.min(radius, right, bottom);
  const arc = (dx: number, dy: number) => `A ${r} ${r} 0 0 1 ${point(dx, dy)}`;
  return [
    `M ${point(r - right, -bottom)}`,
    `L ${point(right - r, -bottom)}`, arc(right, r - bottom),
    `L ${point(right, bottom - r)}`, arc(right - r, bottom),
    `L ${point(r - right, bottom)}`, arc(-right, bottom - r),
    `L ${point(-right, r - bottom)}`, arc(r - right, -bottom),
    "Z",
  ].join(" ");
}

type PaintStyle = Pick<CSSStyleDeclaration,
  "outlineStyle" | "outlineColor" | "outlineWidth" | "outlineOffset" | "boxShadow">;

const clear = (color: string) => color === "" || color === "transparent" || /(^rgba\(.*,|\/)\s*0\)$/.test(color);

/** How far a solid outline or ring paints beyond a box. A soft glow is left out:
 *  a hard cut would show in it. */
export function paintReach(style: PaintStyle): number {
  const px = (value: string) => Number.parseFloat(value) || 0;
  let reach = style.outlineStyle && style.outlineStyle !== "none" && !clear(style.outlineColor)
    ? px(style.outlineOffset) + px(style.outlineWidth) : 0;
  for (const shadow of (style.boxShadow || "").split(/,(?![^(]*\))/)) {
    if (shadow.includes("inset")) continue;
    const color = /[a-z]+\([^)]*\)/.exec(shadow)?.[0] ?? "";
    const lengths = shadow.replace(color, "").trim().split(/\s+/).filter((part) => /^-?[\d.]+(px)?$/.test(part));
    if (lengths.length === 4 && px(lengths[2]) === 0 && !(color && clear(color))) {
      reach = Math.max(reach, px(lengths[3]));
    }
  }
  return reach;
}

/** Where a part stands on screen now. */
export function partShape({ element, reach, radius }: TilePart): Shape | null {
  const rect = element.getBoundingClientRect();
  if (!(rect.width > 0 && rect.height > 0)) return null;
  const centre = { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
  if (!(element instanceof HTMLElement)) {
    return { ...centre, w: rect.width, h: rect.height, angleDeg: 0, radius: 0 };
  }
  const { offsetWidth: width, offsetHeight: height } = element;
  if (!(width > 0 && height > 0)) return null;
  const angleDeg = tileAngle(element);
  const angle = (angleDeg * Math.PI) / 180;
  // The bounding box of a tilted part is wider than the part.
  const scale = rect.width / (width * Math.abs(Math.cos(angle)) + height * Math.abs(Math.sin(angle)));
  return {
    ...centre,
    w: (width + 2 * reach) * scale,
    h: (height + 2 * reach) * scale,
    angleDeg,
    radius: (radius + reach) * scale,
  };
}

/** Whether any corner of `shape` lies outside `box`. */
function sticksOut(shape: Shape, box: TileBox): boolean {
  const toBox = (-box.angleDeg * Math.PI) / 180;
  const [dx, dy] = [shape.x - box.x, shape.y - box.y];
  const turn = ((shape.angleDeg - box.angleDeg) * Math.PI) / 180;
  const [cos, sin] = [Math.abs(Math.cos(turn)), Math.abs(Math.sin(turn))];
  return Math.abs(dx * Math.cos(toBox) - dy * Math.sin(toBox)) + (shape.w * cos + shape.h * sin) / 2 > box.w / 2 + 0.5
    || Math.abs(dx * Math.sin(toBox) + dy * Math.cos(toBox)) + (shape.w * sin + shape.h * cos) / 2 > box.h / 2 + 0.5;
}

/**
 * What the tile paints outside its own box now: badges, the P/T box, attached
 * cards, outlines. Read once, since it asks for every descendant's style; where
 * each part stands is then measured per frame with `partShape`.
 */
export function partsBeyond(tile: HTMLElement, box: TileBox): TilePart[] {
  const parts: TilePart[] = [];
  const walk = (element: Element) => {
    // Only its live marks are there, and the card on its way belongs in front of them.
    if (element.hasAttribute(ARRIVING_ATTRIBUTE)) return;
    const style = window.getComputedStyle(element);
    if (style.display === "none" || style.visibility === "hidden" || style.opacity === "0") return;
    const clips = style.overflowX !== "" && style.overflowX !== "visible";
    const picture = element.matches("img, canvas, svg");
    const part = { element, reach: paintReach(style), radius: Number.parseFloat(style.borderTopLeftRadius) || 0 };
    const paints = picture || part.reach > 0
      || (style.backgroundImage !== "" && style.backgroundImage !== "none")
      || !clear(style.backgroundColor)
      || (style.borderTopStyle !== "" && style.borderTopStyle !== "none" && Number.parseFloat(style.borderTopWidth) > 0)
      || Array.from(element.childNodes).some((node) => node.nodeType === Node.TEXT_NODE && node.textContent?.trim())
      // What a clipping box holds paints no further than the box.
      || (clips && (element.querySelector("img, canvas, svg") !== null || Boolean(element.textContent?.trim())));
    const shape = paints ? partShape(part) : null;
    if (shape && sticksOut(shape, box)) parts.push(part);
    if (!clips && !picture) Array.from(element.children).forEach(walk);
  };
  Array.from(tile.children).forEach(walk);
  return parts;
}

/** The tile's own box, with the outline its ring paints around it. */
export function tileShape(tile: TileBox, zoom: number, reach: number): Shape {
  return {
    ...tile,
    w: tile.w + 2 * reach * zoom,
    h: tile.h + 2 * reach * zoom,
    radius: (TILE_RADIUS + reach) * zoom,
  };
}
