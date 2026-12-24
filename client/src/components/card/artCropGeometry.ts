// The name bar's ceilings grow with the screen above 1920×1080, like the
// counters and P/T box below. The compact branch is under 500px tall, where
// the screen scale is always 1.
export function artCropHeaderHeight(isCompactHeight: boolean): string {
  return isCompactHeight
    ? "clamp(8px, calc(var(--art-crop-h) * 0.16), 12px)"
    : "clamp(8px, calc(var(--art-crop-h) * 0.18), calc(20px * var(--screen-scale)))";
}

export const ART_CROP_PT_OUTER_PADDING = "clamp(1px, calc(var(--art-crop-h) * 0.018), calc(2px * var(--screen-scale)))";
export const ART_CROP_PT_INNER_PADDING = "clamp(0px, calc(var(--art-crop-h) * 0.012), calc(1px * var(--screen-scale)))";
export const ART_CROP_PT_NUMBER_SIZE = "clamp(9px, calc(var(--art-crop-h) * 0.145), calc(14px * var(--screen-scale)))";
export const ART_CROP_PT_OVERHANG = 3;

// One line, both sets of padding and the two 1px borders, less the overhang.
export const ART_CROP_PT_INSET = `calc(${ART_CROP_PT_NUMBER_SIZE} + 2 * (${ART_CROP_PT_OUTER_PADDING} + ${ART_CROP_PT_INNER_PADDING}) + 2px - ${ART_CROP_PT_OVERHANG}px)`;
