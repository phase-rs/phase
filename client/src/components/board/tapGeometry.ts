import type { DerivedViews, GameObject, ObjectId } from "../../adapter/types.ts";
import type { BattlefieldCardDisplay, TapRotation } from "../../stores/preferencesStore.ts";

// Keep the renderer and its scrollport's swept bounds on the same spring.
export const PERMANENT_SPRING = { type: "spring", stiffness: 300, damping: 20, mass: 1 } as const;

/** Compact boards use a smaller angle to avoid crowding adjacent cards. */
export function permanentTapAngle(compactHeight: boolean, rotation: TapRotation): number {
  return compactHeight ? 12 : rotation === "mtga" ? 17 : 90;
}

// Renderer offsets also used by the scrollport's paint envelope.
export const EXILE_GHOST_OFFSET_PX = 20;
const ATTACHMENT_PEEK_PX = 22;
const ATTACHMENT_STACK_STEP_PX = 22;
// Covers diagonal corner controls (12px in each axis) plus their 2px rings.
export const PERMANENT_BADGE_OUTSET_PX = 20;

export function attachmentPeekPx(index: number): number {
  return ATTACHMENT_PEEK_PX + index * ATTACHMENT_STACK_STEP_PX;
}

// KeywordStrip's local geometry. Its column starts INSIDE the face; only the
// protruding part needs clearance, not the column's entire height.
export const KEYWORD_STRIP_GEOMETRY = {
  top: 0.26,
  leftOverlap: 0.15,
  gap: 0.18,
  detailFontScale: 0.4,
  detailOffset: 0.12,
} as const;

export function permanentKeywordStrip(
  display: BattlefieldCardDisplay,
  showKeywordStrip: boolean,
  keywordCount: number,
  faceScale = 1,
) {
  if (!showKeywordStrip || keywordCount === 0) return null;
  const artCrop = display === "art_crop";
  const face = artCrop ? "--art-crop" : "--card";
  const width = `calc(var(${face}-w) * ${faceScale})`;
  const height = `calc(var(${face}-h) * ${faceScale})`;
  const badgeSize = artCrop
    ? `clamp(11px, calc(${width} * 0.22), 22px)`
    : `clamp(13px, calc(${width} * 0.2), 26px)`;
  const maxVisible = artCrop ? 4 : 5;
  const cells = Math.min(keywordCount, maxVisible);
  const { top, leftOverlap, gap, detailFontScale, detailOffset } = KEYWORD_STRIP_GEOMETRY;
  // Include the 1px badge rings and the detail's bottom protrusion. Sum the
  // orthogonal overhangs: their sum bounds their distance at every tap angle.
  const bottom = `max(0px, calc(${height} * ${top} + ${badgeSize} * ${cells + (cells - 1) * gap + detailFontScale * detailOffset} + 1px - ${height}))`;
  return {
    badgeSize,
    maxVisible,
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
  const outsets = [object.class_level != null ? "5px" : "0px"];
  let rotations = 1;
  if (object.attachments.length > 0) outsets.push(`${PERMANENT_BADGE_OUTSET_PX}px`);
  const starts: string[] = [];
  const ends: string[] = [];
  const inlines: string[] = [];
  object.attachments.forEach((id, index) => {
    if (!objects[id] || path.has(id)) return;
    const child = permanentPaintEnvelope(id, objects, derived, display, showKeywordStrip, faceScale, tapAngle, path);
    const peek = attachmentPeekPx(index);
    // This center offset rotates with its ancestors, not with the child itself.
    const offset = tapOffsetSweep(peek, tapAngle * path.size);
    starts.push(`calc(${offset.blockStart}px + ${child.blockStart})`);
    ends.push(`calc(${offset.blockEnd}px + ${child.blockEnd})`);
    inlines.push(`calc(${peek}px + ${child.inline})`);
    // A nested permanent can rotate independently inside its rotating host.
    rotations = Math.max(rotations, child.rotations + 1);
  });
  const exileCount = derived?.linked_exile_ids?.[objectId]?.length ?? 0;
  if (exileCount > 0) {
    // Ghosts offset in BOTH axes. Include the collapsed +N badge as well.
    outsets.push(`${Math.SQRT2 * exileCount * EXILE_GHOST_OFFSET_PX + PERMANENT_BADGE_OUTSET_PX}px`);
  }
  const strip = permanentKeywordStrip(
    display, showKeywordStrip, derived?.battlefield_keyword_badges?.[objectId]?.length ?? 0, faceScale,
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

// The first peak of an underdamped spring starting at rest. Untapping has the
// same overshoot on the other side of zero; absolute angles cover both sweeps.
const SWEEP_MULTIPLIER = 1 + Math.exp(
  -Math.PI * PERMANENT_SPRING.damping
  / Math.sqrt(4 * PERMANENT_SPRING.stiffness * PERMANENT_SPRING.mass - PERMANENT_SPRING.damping ** 2),
);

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
    block: `max(0px, calc((${width} * sin(${blockPeak}) + ${height} * cos(${blockPeak}) - ${height}) / 2))`,
    inline: `max(0px, calc((${height} * sin(${inlinePeak}) + ${width} * cos(${inlinePeak}) - ${width}) / 2))`,
  };
}

/** Resting-pose overhang of a tilted card beyond its layout box, per unit of card height, on each side.
 * A card of aspect w/h = `aspect` rotated by `angle` paints (h*sin + w*cos) wide and (w*sin + h*cos) tall around the same
 * centre; the excess over its layout box is what a neighbour or the next row must leave free so tilted cards never
 * overlap or cross into another row. Rows reserve it permanently (tapping must not reflow the row).
 */
export function tapRestOverhang(aspect: number, angle: number): { inline: number; block: number } {
  const a = angle * Math.PI / 180;
  return {
    inline: Math.max(0, (Math.sin(a) + aspect * (Math.cos(a) - 1)) / 2),
    block: Math.max(0, (aspect * Math.sin(a) + Math.cos(a) - 1) / 2),
  };
}

/** The same resting overhang resolved in the row's own CSS size context from the rendered face (`--card-w/h` or `--art-crop-w/h`, times
 * the largest group scale in the row), so rows whose face aspect differs from the nominal one (lands and support render art-crop
 * faces at about 1.18, creatures at 4:3) reserve what they actually paint. `shrink` scales the block reserve (1 = all of it).
 */
export function tapRestOverhangCss(face: "--card" | "--art-crop", angle: number, scale: number, shrink = 1) {
  const a = angle * Math.PI / 180;
  const w = `(var(${face}-w) * ${scale})`;
  const h = `(var(${face}-h) * ${scale})`;
  return {
    inline: `max(0px, calc((${h} * ${Math.sin(a)} + ${w} * ${Math.cos(a) - 1}) / 2))`,
    block: `max(0px, calc((${w} * ${Math.sin(a)} + ${h} * ${Math.cos(a) - 1}) / 2 * ${shrink}))`,
  };
}
