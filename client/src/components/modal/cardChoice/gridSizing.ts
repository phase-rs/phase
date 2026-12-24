interface GridFit {
  width: number;
  height: number;
  nominal: number;
  columnGap: number;
  rowGap: number;
  sectionGap: number;
  tileExtraHeight: number;
  sections: { count: number; headerHeight: number }[];
}

/** Largest tile that fits every section, or main's 92px floor if none fits. */
export function fitGridCardWidth({
  width, height, nominal, columnGap, rowGap, sectionGap, tileExtraHeight, sections,
}: GridFit): number {
  const fits = (cardWidth: number) => {
    if (cardWidth > width) return false;
    const columns = Math.max(1, Math.floor((width + columnGap) / (cardWidth + columnGap)));
    const needed = sections.reduce((total, section) => {
      const rows = Math.ceil(section.count / columns);
      return total + section.headerHeight + rows * (cardWidth * 1.4 + tileExtraHeight)
        + Math.max(0, rows - 1) * rowGap;
    }, Math.max(0, sections.length - 1) * sectionGap);
    return needed <= height;
  };
  if (fits(nominal)) return nominal;
  if (!fits(92)) return 92;
  // CSS layout uses 1/64px units. Search those units, rounding down so the
  // last card never crosses the scrollport by a fractional pixel.
  let low = 92 * 64;
  let high = Math.floor(nominal * 64);
  while (low < high) {
    const middle = Math.ceil((low + high) / 2);
    if (fits(middle / 64)) low = middle;
    else high = middle - 1;
  }
  return low / 64;
}
