/**
 * The height a grid row's percentage resolves against: the board grid's content box. It is shorter than the window
 * when the docked game log sits under it, and shorter than the grid's own box while the connection banner pads the
 * top (a row's percentage does not count padding). Falls back to the window where no grid is drawn (a test DOM).
 */
export function boardGridHeightPx(): number {
  const grid = document.querySelector<HTMLElement>('[data-flex-zone="battlefield"]')?.parentElement;
  if (!grid) return window.innerHeight;
  const style = getComputedStyle(grid);
  const padding = (Number.parseFloat(style.paddingTop) || 0) + (Number.parseFloat(style.paddingBottom) || 0);
  const height = grid.getBoundingClientRect().height - padding;
  return height > 0 ? height : window.innerHeight;
}
