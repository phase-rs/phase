// How a flying full card becomes the battlefield art-crop tile: the card closes
// around its art while the tile's frame, name and badges take over, and is the
// tile at touchdown. Pure, so every frame follows from the flight's pose.

import { CARD_ASPECT } from "../constants/ui.ts";

export interface Box {
  x: number;
  y: number;
  w: number;
  h: number;
}

// Parts of a plain 2015-frame `normal` picture, as fractions of it. The art
// window is measured by matching `art_crop` inside `normal`; the other frames
// that `growVerdict` turns away would not line up.
export const ART_WINDOW: Box = { x: 0.0799, y: 0.1147, w: 0.8402, h: 0.4402 };
export const TITLE: Box = { x: 0.06, y: 0.043, w: 0.88, h: 0.063 };
/** Type line, rules text and flavour text, inside the frame's border. */
export const TEXT: Box = { x: 0.078, y: 0.562, w: 0.844, h: 0.356 };
/** A sliver beside the text with nothing printed on it. */
export const TEXT_BLANK: Box = { x: 0.078, y: TEXT.y, w: 0.006, h: TEXT.h };
/** The printed power/toughness box. */
export const PT: Box = { x: 0.777, y: 0.892, w: 0.178, h: 0.064 };
/** The name's left edge in the title bar, and its type size over the card's width. */
const TITLE_TEXT_X = 0.085;
const TITLE_TYPE = 0.05;

/** The printed text is gone by here, before the closing edge reaches it. */
export const TEXT_GONE_AT = 1 / 3;
/** When the tile's badge takes over from the printed box. */
export const PT_SWAP = 0.1;
/** The card's lower half closes up to the art between these. */
const CLOSE_FROM = 0.24;
const CLOSE_TO = 0.66;
/** When the tile's name takes over from the printed one. */
export const NAME_SWAP = 0.7;
/** How long a card that can grow into its tile waits for the tile's pictures. */
export const GROW_READY_MAX_MS = 100;
/** The least a flight still waits after its first look, when a long commit
 *  frame has already used up the wait above. */
export const GROW_LATE_LOOK_MS = 50;

/** When a flight due to leave at `leaveAt`, which first found the pictures
 *  loading at `lookedAt`, stops waiting for them. */
export function growWaitEndMs(leaveAt: number, lookedAt: number): number {
  return Math.max(leaveAt + GROW_READY_MAX_MS, lookedAt + GROW_LATE_LOOK_MS);
}

/** The landed tile, in its own layout px. */
export interface TileGeometry {
  width: number;
  height: number;
  art: Box;
  artRadius: number;
  name: (Box & { fontPx: number }) | null;
  pt: Box | null;
  icon: Box | null;
}

export interface GrowPose {
  /** Raw flight time and eased flight progress, both 0..1. */
  t: number;
  progress: number;
  /** The card as it left. */
  from: { w: number; h: number };
  /** The width the tile has on screen. */
  toWidth: number;
}

/** A part of the tile drawn at one scale: where its own layout px land. */
export interface Placed {
  x: number;
  y: number;
  scale: number;
}

export interface GrowFrame {
  /** Boxes are relative to the flying card's centre, in screen px. */
  art: Box & { radius: number };
  card: Box & {
    /** Top, right, bottom, left. */
    inset: [number, number, number, number];
    radius: number;
    opacity: number;
    ptCut: boolean;
  };
  textFade: number;
  /** Where the tile's layout px land while its art box is `art`. */
  around: { x: number; y: number; sx: number; sy: number };
  frameOpacity: number;
  overArtOpacity: number;
  /** The printed title bar on its way to the header. */
  title: {
    at: Box;
    inset: [number, number, number, number];
    opacity: number;
    /** Covers the printed mana cost, so it leaves whole. */
    costPlate: Box & { opacity: number };
  } | null;
  tileNameOpacity: number;
  pt: (Placed & { opacity: number }) | null;
  icon: (Placed & { opacity: number }) | null;
}

const clamp01 = (v: number) => Math.min(1, Math.max(0, v));
const ramp = (a: number, b: number, t: number) => {
  const f = clamp01((t - a) / (b - a));
  return f * f * (3 - 2 * f);
};
const lerp = (a: number, b: number, f: number) => a + (b - a) * f;
const lerpBox = (a: Box, b: Box, f: number): Box =>
  ({ x: lerp(a.x, b.x, f), y: lerp(a.y, b.y, f), w: lerp(a.w, b.w, f), h: lerp(a.h, b.h, f) });
export const partOf = (card: Box, part: Box): Box =>
  ({ x: card.x + part.x * card.w, y: card.y + part.y * card.h, w: part.w * card.w, h: part.h * card.h });
const insets = (top: number, right: number, bottom: number, left: number): [number, number, number, number] =>
  [Math.max(0, top), Math.max(0, right), Math.max(0, bottom), Math.max(0, left)];

/** One frame of the change. `pips` counts the symbols in the printed mana cost. */
export function growFrame(tile: TileGeometry, pose: GrowPose, pips: number): GrowFrame {
  const { t, progress, from, toWidth } = pose;
  const k = toWidth / tile.width;
  const startW = Math.min(from.w, from.h * CARD_ASPECT);
  const startH = startW / CARD_ASPECT;
  const startArt = partOf({ x: -startW / 2, y: -startH / 2, w: startW, h: startH }, ART_WINDOW);
  const { art: A } = tile;
  const endArt = { x: (A.x - tile.width / 2) * k, y: (A.y - tile.height / 2) * k, w: A.w * k, h: A.h * k };
  const art = lerpBox(startArt, endArt, progress);

  // The card, scaled uniformly, with its art window on the art box.
  const cw = Math.max(art.w / ART_WINDOW.w, (art.h / ART_WINDOW.h) * CARD_ASPECT);
  const ch = cw / CARD_ASPECT;
  const card = {
    x: art.x + art.w / 2 - (ART_WINDOW.x + ART_WINDOW.w / 2) * cw,
    y: art.y + art.h / 2 - (ART_WINDOW.y + ART_WINDOW.h / 2) * ch,
    w: cw,
    h: ch,
  };

  // The tile around the art, stretched so its art box is the art box.
  const sx = art.w / A.w;
  const sy = art.h / A.h;
  const around = { x: art.x - A.x * sx, y: art.y - A.y * sy, sx, sy };
  const onTile = (part: Box) => ({ x: around.x + (part.x + part.w / 2) * sx, y: around.y + (part.y + part.h / 2) * sy });
  const centred = (part: Box, scale: number, at: { x: number; y: number }): Placed =>
    ({ x: at.x - (part.x + part.w / 2) * scale, y: at.y - (part.y + part.h / 2) * scale, scale });

  // The card stays solid and closes to the tile's outline.
  const close = ramp(CLOSE_FROM, CLOSE_TO, t);
  const seen = lerpBox(card, { x: around.x, y: around.y, w: tile.width * sx, h: tile.height * sy }, close);

  let title: GrowFrame["title"] = null;
  const N = tile.name;
  if (N) {
    const typeCard = (N.fontPx * sy) / TITLE_TYPE;
    const home = {
      x: art.x + (N.x - A.x) * sx - (TITLE_TEXT_X - TITLE.x) * typeCard,
      y: art.y + (N.y + N.h / 2 - A.y) * sy - (TITLE.h * typeCard) / CARD_ASPECT / 2,
      w: TITLE.w * typeCard,
      h: (TITLE.h * typeCard) / CARD_ASPECT,
    };
    const at = lerpBox(partOf(card, TITLE), home, ramp(0.08, 0.62, t));
    // Inside the card's black border, so no corner pokes past its rounding.
    const rim = lerp(0.055 * cw, 3 * sx, close);
    const wholeW = at.w / TITLE.w;
    const costStart = 0.928 - pips * 0.052;
    title = {
      at,
      inset: insets(
        seen.y - at.y,
        at.x + at.w - (seen.x + seen.w - rim),
        at.y + at.h - (seen.y + seen.h),
        seen.x + rim - at.x,
      ),
      opacity: t < NAME_SWAP ? 1 : 0,
      costPlate: {
        x: (costStart - TITLE.x) * wholeW,
        y: at.h * 0.1,
        w: (0.93 - costStart) * wholeW,
        h: at.h * 0.8,
        opacity: pips > 0 ? ramp(0.04, 0.2, t) : 0,
      },
    };
  }

  let pt: GrowFrame["pt"] = null;
  if (tile.pt) {
    // The badge starts on the printed box and rides to its own corner.
    const printed = partOf(card, PT);
    const end = onTile(tile.pt);
    pt = {
      ...centred(tile.pt, lerp(printed.h / tile.pt.h, sx, close), {
        x: lerp(printed.x + printed.w / 2, end.x, close),
        y: lerp(printed.y + printed.h / 2, end.y, close),
      }),
      opacity: t < PT_SWAP ? 0 : 1,
    };
  }

  return {
    art: { ...art, radius: tile.artRadius * k * progress },
    card: {
      ...card,
      inset: insets(
        seen.y - card.y,
        card.x + card.w - seen.x - seen.w,
        card.y + card.h - seen.y - seen.h,
        seen.x - card.x,
      ),
      radius: lerp(0.046 * cw, tile.artRadius * sx, close),
      opacity: t < NAME_SWAP ? 1 : 0,
      ptCut: tile.pt !== null && t >= PT_SWAP,
    },
    textFade: ramp(0, TEXT_GONE_AT, t),
    around,
    frameOpacity: ramp(0.42, 0.66, t),
    overArtOpacity: ramp(0.66, 0.9, t),
    title,
    tileNameOpacity: t < NAME_SWAP ? 0 : 1,
    pt,
    // The keyword icon is its own top layer, so it is never half covered.
    icon: tile.icon && { ...centred(tile.icon, sx, onTile(tile.icon)), opacity: ramp(0.7, 0.88, t) },
  };
}
