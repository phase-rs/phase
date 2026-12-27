import type { DerivedViews, GameObject, ObjectId } from "../../adapter/types.ts";
import type { BattlefieldCardDisplay, TapRotation } from "../../stores/preferencesStore.ts";
import { getKeywordRows } from "../../viewmodel/keywordRows.ts";
import { PERMANENT_SPRING, springPeakMultiplier } from "./permanentSpring.ts";

// Keep the renderer and its scrollport's swept bounds on the same spring.
export { PERMANENT_SPRING };

/** The "mtga" tilt is the 8 degrees MTG Arena draws. Classic is a quarter turn, which compact boards soften to avoid crowding. */
export function permanentTapAngle(compactHeight: boolean, rotation: TapRotation): number {
  return rotation === "mtga" ? 8 : compactHeight ? 12 : 90;
}

/** Whether a row reserves room above and below for this tilt. A small tilt does not (its corners use the space between rows, as in
 * MTG Arena); a quarter turn does. A creature row keeps a small tilt's corner free on its line side only (BattlefieldRow). */
const reservesBlock = (angle: number) => angle > 45;

// Renderer offsets also used by the scrollport's paint envelope.
export const EXILE_GHOST_OFFSET_PX = 20;
const ATTACHMENT_PEEK_PX = 22;
const ATTACHMENT_STACK_STEP_PX = 22;
// Covers diagonal corner controls (12px in each axis) plus their 2px rings.
export const PERMANENT_BADGE_OUTSET_PX = 20;

export function visibleExileGhostCount(linkCount: number, expanded = false): number {
  return expanded ? linkCount : Math.min(linkCount, 1);
}

/** The count sits one step below the last visible ghost. */
export function exileCountBadgeOffsetPx(visibleGhosts: number): number {
  return (visibleGhosts + 1) * EXILE_GHOST_OFFSET_PX;
}

export function attachmentPeekPx(index: number): number {
  return ATTACHMENT_PEEK_PX + index * ATTACHMENT_STACK_STEP_PX;
}

// KeywordStrip's local geometry (design A). Its column starts INSIDE the face;
// only the protruding part needs clearance, not the column's entire height.
// The budget is three cells including the "+N" overflow cell, so the column
// never runs below the card: top + height cap < 100% of the face.
export const KEYWORD_STRIP_GEOMETRY = {
  top: 0.17,
  leftOverlap: 0.15,
  /** Fixed 2px between cells, not an em fraction: it stays a hairline at every size. */
  gapPx: 2,
  maxCells: 3,
  /** Share of the face height the column may occupy. */
  maxHeight: 0.76,
} as const;

export function permanentKeywordBadgeSize(display: BattlefieldCardDisplay, faceWidth: string): string {
  return display === "art_crop"
    ? `clamp(11px, calc(${faceWidth} * 0.22), calc(22px * var(--deco-scale, var(--screen-scale))))`
    : `clamp(11px, calc(${faceWidth} * 0.2), calc(24px * var(--deco-scale, var(--screen-scale))))`;
}

export function permanentKeywordStrip(
  display: BattlefieldCardDisplay,
  showKeywordStrip: boolean,
  keywordCount: number,
  faceScale = 1,
) {
  if (!showKeywordStrip || keywordCount === 0) return null;
  const artCrop = display === "art_crop";
  const face = artCrop ? "--art-crop" : "--card";
  const height = `calc(var(${face}-h) * ${faceScale})`;
  const badgeSize = permanentKeywordBadgeSize(display, `calc(var(${face}-w) * ${faceScale})`);
  const { top, leftOverlap, gapPx, maxCells, maxHeight } = KEYWORD_STRIP_GEOMETRY;
  const availableHeight = `calc(${height} * ${maxHeight})`;
  const cells = Math.min(keywordCount, maxCells);
  const column = `min(calc(${badgeSize} * ${cells} + ${(cells - 1) * gapPx}px), ${availableHeight})`;
  // Include the 1px marker outline. Sum the orthogonal overhangs: their sum
  // bounds their distance at every tap angle.
  const bottom = `max(0px, calc(${height} * ${top} + ${column} + 1px - ${height}))`;
  return {
    badgeSize,
    availableHeight,
    outset: `calc(${badgeSize} * ${leftOverlap} + 1px + ${bottom})`,
  };
}

/** Conservative swept paint bounds, including the fully expanded attachment tree.
 * Reserve them while collapsed too: selection must not move the clipping edge.
 * Decorations use a radial bound; attachment translations retain their direction
 * through every ancestor's tap/untap sweep instead of padding every side equally.
 * This reads public display membership, not attachment legality or card rules.
 */
export function permanentPaintEnvelope(
  objectId: ObjectId,
  objects: Record<string, GameObject>,
  derived: DerivedViews | undefined,
  display: BattlefieldCardDisplay,
  showKeywordStrip: boolean,
  faceScale: number,
  tapAngle: number,
  path = new Set<ObjectId>(),
): { blockStart: string; blockEnd: string; inline: string; rotations: number; hasAttachments: boolean; layoutBlock: number } {
  const object = objects[objectId];
  if (!object || path.has(objectId)) {
    return { blockStart: "0px", blockEnd: "0px", inline: "0px", rotations: 0, hasAttachments: false, layoutBlock: 0 };
  }
  path.add(objectId);
  const outsets = ["0px"];
  let rotations = 1;
  if (object.attachments.length > 0) outsets.push(`calc(${PERMANENT_BADGE_OUTSET_PX}px * var(--deco-scale, var(--screen-scale)))`);
  const starts: string[] = [];
  const ends: string[] = [];
  const inlines: string[] = [];
  object.attachments.forEach((id, index) => {
    if (!objects[id] || path.has(id)) return;
    const child = permanentPaintEnvelope(id, objects, derived, display, showKeywordStrip, faceScale, tapAngle, path);
    const peek = attachmentPeekPx(index);
    // This center offset rotates with its ancestors, not with the child itself.
    const offset = tapOffsetSweep(peek, tapAngle * path.size);
    starts.push(`calc(${offset.blockStart}px * var(--deco-scale, var(--screen-scale)) + ${child.blockStart})`);
    ends.push(`calc(${offset.blockEnd}px * var(--deco-scale, var(--screen-scale)) + ${child.blockEnd})`);
    inlines.push(`calc(${peek}px * var(--deco-scale, var(--screen-scale)) + ${child.inline})`);
    // A nested permanent can rotate independently inside its rotating host.
    rotations = Math.max(rotations, child.rotations + 1);
  });
  const exileCount = derived?.linked_exile_ids?.[objectId]?.length ?? 0;
  if (exileCount > 0) {
    // Ghosts offset in BOTH axes. Include the collapsed +N badge as well.
    outsets.push(`calc(${Math.SQRT2 * exileCount * EXILE_GHOST_OFFSET_PX + PERMANENT_BADGE_OUTSET_PX}px * var(--deco-scale, var(--screen-scale)))`);
  }
  const strip = permanentKeywordStrip(
    display, showKeywordStrip, getKeywordRows(derived, objectId)?.length ?? 0, faceScale,
  );
  if (strip) outsets.push(strip.outset);
  path.delete(objectId);
  const ownOutset = `max(${outsets.join(", ")})`;
  return {
    blockStart: `max(${[ownOutset, ...starts].join(", ")})`,
    blockEnd: `max(${[ownOutset, ...ends].join(", ")})`,
    inline: `max(${[ownOutset, ...inlines].join(", ")})`,
    rotations,
    hasAttachments: object.attachments.length > 0,
    // PermanentCard reserves this below the root in normal flow as well.
    layoutBlock: exileCount * EXILE_GHOST_OFFSET_PX,
  };
}

// Untapping has the same overshoot on the other side of zero; absolute angles cover both sweeps.
const SWEEP_MULTIPLIER = springPeakMultiplier(PERMANENT_SPRING);

/** Keep the edge tween inside the spring sweep already reserved by the rows.
 * The same angular bound also covers independently rotating attachments.
 */
export function permanentTapOvershoot(angle: number): number {
  return Math.min(5, angle * (SWEEP_MULTIPLIER - 1));
}

/** Extremal vertical projection of a rightward attachment-center offset.
 * Untap overshoots past zero; deep trees can also sweep past 180 degrees.
 */
function tapOffsetSweep(offset: number, angle: number) {
  const positive = angle * Math.PI / 180 * SWEEP_MULTIPLIER;
  const negative = angle * Math.PI / 180 * (SWEEP_MULTIPLIER - 1);
  const maxSin = (limit: number) => Math.sin(Math.min(Math.PI / 2, limit));
  const minSin = (limit: number) => Math.min(0, Math.sin(Math.min(3 * Math.PI / 2, limit)));
  return {
    blockStart: offset * Math.max(maxSin(negative), -minSin(positive)),
    blockEnd: offset * Math.max(maxSin(positive), -minSin(negative)),
  };
}

/** Maximum centered-rotation overhang, resolved in each row's CSS size context.
 * `angle` includes any independently rotating attachment descendants; the
 * fixed-pixel paint outset is added by the caller, outside face-size scaling.
 */
export function tapSweepClearance(face: "--card" | "--art-crop", angle: number) {
  const sweep = Math.min(Math.PI / 2, angle * Math.PI / 180 * SWEEP_MULTIPLIER);
  const width = `var(${face}-w)`;
  const height = `var(${face}-h)`;
  // w*sin(a) + h*cos(a) peaks at atan2(w,h), not necessarily at the
  // destination angle. Classic crosses that peak in each axis; small angles
  // reserve only the part of the sweep they actually traverse, plus overshoot.
  const blockPeak = `min(${sweep}rad, atan2(${width}, ${height}))`;
  const inlinePeak = `min(${sweep}rad, atan2(${height}, ${width}))`;
  return {
    block: `max(0px, calc(${projectedOverhangCss(height, width, blockPeak)}))`,
    inline: `max(0px, calc(${projectedOverhangCss(width, height, inlinePeak)}))`,
  };
}

/** The full-card face is an inline-block inside a block wrapper, so the wrapper (and the tilting root) is taller than the face by the line
 * box's gap below the baseline, about 0.3em at the board's font. The tilt pivots on the taller box, so the reserve counts it. */
export const FULL_CARD_LINE_GAP_EM = 0.3;
/** A small tilt's layer: above the lands and support cells (z-10), below the seat HUD (z-20). */
export const TILTED_CARD_Z_INDEX = 11;
const ROOT_FONT_PX = 16;

/** Rounding slack on each side of a tapped card: a split pane's zoomed cards round past an exact reserve. */
const INLINE_SLACK_PX = 1;

/** How far a `width` x `height` face rotated by `angle` radians paints past each side of its own width, around the same centre.
 * Swap the two to get how far it paints above and below its height. */
const projectedOverhang = (width: number, height: number, angle: number) => (height * Math.sin(angle) + width * (Math.cos(angle) - 1)) / 2;
/** The same projection in CSS, where `peak` is the angle expression to evaluate it at. */
const projectedOverhangCss = (width: string, height: string, peak: string) =>
  `(${height} * sin(${peak}) + ${width} * cos(${peak}) - ${width}) / 2`;

/** The furthest angle (radians) the tap spring reaches on the way to `angle`: it overshoots. */
const sweptAngle = (angle: number) => Math.min(Math.PI / 2, angle * Math.PI / 180 * SWEEP_MULTIPLIER);
/** The angle the inline reserve is sized for. A small tilt takes its resting reserve (its overshoot paints into the row gap, and a
 * wider reserve wraps narrow lands rows); a quarter turn paints widest halfway, so it takes the whole sweep. */
const inlineAngle = (angle: number) => (angle > 45 ? sweptAngle(angle) : angle * Math.PI / 180);
/** The angle at which a face of aspect w/h = `aspect` paints widest within that reserve. */
const inlinePeakAngle = (aspect: number, angle: number) => Math.min(inlineAngle(angle), Math.atan2(1, aspect));

/** The part of a tapped card's inline overhang that does not scale with card height (the full-card line gap), in px per side, at the
 * same angle as the part that does. */
export function tapRestOverhangFixedPx(isArtCrop: boolean, aspect: number, angle: number): number {
  return INLINE_SLACK_PX + (isArtCrop ? 0 : FULL_CARD_LINE_GAP_EM * ROOT_FONT_PX * Math.sin(inlinePeakAngle(aspect, angle)) / 2);
}

/** How far a resting tilt of `angle` degrees paints above (and below) a face, per unit of card height. */
export function tapRestSpill(aspect: number, angle: number): number {
  return projectedOverhang(1, aspect, angle * Math.PI / 180);
}

/** The room a row reserves per side for a tilting card, per unit of card height. A card of aspect w/h = `aspect` rotated by x paints
 * (h*sin x + w*cos x) wide and (w*sin x + h*cos x) tall around the same centre; each peaks at its own angle. A classic 90-degree tap
 * reserves both over the WHOLE spring (it overshoots and paints widest halfway); a small tilt reserves only its resting width.
 */
export function tapRestOverhang(aspect: number, angle: number): { inline: number; block: number } {
  const block = Math.min(sweptAngle(angle), Math.atan2(aspect, 1));
  return {
    inline: Math.max(0, projectedOverhang(aspect, 1, inlinePeakAngle(aspect, angle))),
    block: reservesBlock(angle) ? Math.max(0, projectedOverhang(1, aspect, block)) : 0,
  };
}

/** The same swept overhang resolved in the row's own CSS size context from the rendered face (`--card-w/h` or `--art-crop-w/h`, times
 * the largest group scale in the row), so rows whose face aspect differs from the nominal one (lands and support render art-crop
 * faces at about 1.18, creatures at 4:3) reserve what they actually paint.
 */
export function tapRestOverhangCss(face: "--card" | "--art-crop", angle: number, scale: number) {
  const w = `(var(${face}-w) * ${scale})`;
  const h = `(var(${face}-h) * ${scale})`;
  // The full-card face sits in an inline-block, so the box that tilts is taller than the face by the line gap below it; its
  // top corner swings out that much further (see FULL_CARD_LINE_GAP_EM).
  const hInline = face === "--card" ? `(${h} + ${FULL_CARD_LINE_GAP_EM}em)` : h;
  const blockPeak = `min(${sweptAngle(angle)}rad, atan2(${w}, ${h}))`;
  const inlinePeak = `min(${inlineAngle(angle)}rad, atan2(${hInline}, ${w}))`;
  return {
    inline: `max(0px, calc(${projectedOverhangCss(w, hInline, inlinePeak)} + ${INLINE_SLACK_PX}px))`,
    block: reservesBlock(angle) ? `max(0px, calc(${projectedOverhangCss(h, w, blockPeak)}))` : "0px",
  };
}

/** How far a small tilt paints above and below its own box, on each side: room a row does not reserve. At rest, or at the furthest
 * the tap spring swings (what a scrollport, which clips, has to hold). */
export function tapSpillCss(face: "--card" | "--art-crop", angle: number, scale: number, pose: "rest" | "swept" = "rest"): string {
  const rad = pose === "swept" ? sweptAngle(angle) : angle * Math.PI / 180;
  return `calc((var(${face}-w) * ${scale * Math.sin(rad)} + var(${face}-h) * ${scale * (Math.cos(rad) - 1)}) / 2)`;
}

/** How much further than the resting reserve a small tilt's spring overshoot paints sideways. Between cards it falls in the row gap;
 * a row adds it once at each of its own edges. */
export function tapInlineOvershootCss(face: "--card" | "--art-crop", angle: number): string {
  const rest = inlineAngle(angle);
  const swept = sweptAngle(angle);
  const w = `var(${face}-w)`;
  const h = `var(${face}-h)`;
  return swept > rest
    ? `max(0px, calc((${h} * ${Math.sin(swept) - Math.sin(rest)} + ${w} * ${Math.cos(swept) - Math.cos(rest)}) / 2))`
    : "0px";
}
