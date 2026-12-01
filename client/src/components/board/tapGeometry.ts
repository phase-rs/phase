import type { TapRotation } from "../../stores/preferencesStore.ts";

// Keep the renderer and its scrollport's swept bounds on the same spring.
export const PERMANENT_SPRING = { type: "spring", stiffness: 300, damping: 20, mass: 1 } as const;

/** Compact boards use a smaller angle to avoid crowding adjacent cards. */
export function permanentTapAngle(compactHeight: boolean, rotation: TapRotation): number {
  return compactHeight ? 12 : rotation === "mtga" ? 17 : 90;
}

// The first peak of an underdamped spring starting at rest. Untapping has the
// same overshoot on the other side of zero; absolute angles cover both sweeps.
const SWEEP_MULTIPLIER = 1 + Math.exp(
  -Math.PI * PERMANENT_SPRING.damping
  / Math.sqrt(4 * PERMANENT_SPRING.stiffness * PERMANENT_SPRING.mass - PERMANENT_SPRING.damping ** 2),
);

/** Maximum centered-rotation overhang, resolved in each row's CSS size context. */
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
