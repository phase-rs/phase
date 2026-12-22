// The name bar's ceilings grow with the screen above 1920×1080, like the
// counters and P/T box below. The compact branch is under 500px tall, where
// the screen scale is always 1.
export function artCropHeaderHeight(isCompactHeight: boolean): string {
  return isCompactHeight
    ? "clamp(8px, calc(var(--art-crop-h) * 0.16), 12px)"
    : "clamp(8px, calc(var(--art-crop-h) * 0.18), calc(20px * var(--screen-scale)))";
}

/** Top edge of the art image in an art-crop card: the 4px frame (1px border + 3px padding) and the art's 1px border sit below the name bar. */
export function artCropArtTop(isCompactHeight: boolean): string {
  return `calc(${artCropHeaderHeight(isCompactHeight)} + 5px)`;
}
