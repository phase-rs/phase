import type { DerivedViews, GameObject, ObjectId } from "../../adapter/types.ts";
import type { TapRotation } from "../../stores/preferencesStore.ts";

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

/** Conservative paint envelope, including the fully expanded attachment tree.
 * Reserve it while collapsed too: selection must not move the clipping edge
 * during a tap/untap. Offsets are distances, so remain bounds under rotation.
 * This reads public display membership, not attachment legality or card rules.
 */
export function permanentPaintEnvelope(
  objectId: ObjectId,
  objects: Record<string, GameObject>,
  derived: DerivedViews | undefined,
  path = new Set<ObjectId>(),
): { outset: number; rotations: number } {
  const object = objects[objectId];
  if (!object || path.has(objectId)) return { outset: 0, rotations: 0 };
  path.add(objectId);
  let outset = object.class_level != null ? 5 : 0;
  let rotations = 1;
  if (object.attachments.length > 0) outset = PERMANENT_BADGE_OUTSET_PX;
  object.attachments.forEach((id, index) => {
    if (!objects[id] || path.has(id)) return;
    const child = permanentPaintEnvelope(id, objects, derived, path);
    outset = Math.max(outset, attachmentPeekPx(index) + child.outset);
    // A nested permanent can rotate independently inside its rotating host.
    rotations = Math.max(rotations, child.rotations + 1);
  });
  const exileCount = derived?.linked_exile_ids?.[objectId]?.length ?? 0;
  if (exileCount > 0) {
    // Ghosts offset in BOTH axes. Include the collapsed +N badge as well.
    outset = Math.max(outset, Math.SQRT2 * exileCount * EXILE_GHOST_OFFSET_PX + PERMANENT_BADGE_OUTSET_PX);
  }
  const keywordCount = derived?.battlefield_keyword_badges?.[objectId]?.length ?? 0;
  if (keywordCount > 0) {
    // KeywordStrip caps at five cells, 26px each, with .18em gaps. Bounding
    // the entire column also covers its left overhang and detail sub-badges.
    outset = Math.max(outset, Math.min(keywordCount, 5) * 26 * 1.18 + PERMANENT_BADGE_OUTSET_PX);
  }
  path.delete(objectId);
  return { outset, rotations };
}

// The first peak of an underdamped spring starting at rest. Untapping has the
// same overshoot on the other side of zero; absolute angles cover both sweeps.
const SWEEP_MULTIPLIER = 1 + Math.exp(
  -Math.PI * PERMANENT_SPRING.damping
  / Math.sqrt(4 * PERMANENT_SPRING.stiffness * PERMANENT_SPRING.mass - PERMANENT_SPRING.damping ** 2),
);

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
