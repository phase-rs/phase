/**
 * The height a grid row's percentage resolves against: the board grid's own box, which is shorter than the window
 * when the docked game log sits under it. Falls back to the window where no grid is drawn (a test DOM).
 */
export function boardGridHeightPx(): number {
  const grid = document.querySelector<HTMLElement>('[data-flex-zone="battlefield"]')?.parentElement;
  const height = grid?.getBoundingClientRect().height ?? 0;
  return height > 0 ? height : window.innerHeight;
}
