/** Decoration only. These marks never participate in a release decision. */
export function markPlaySurface(card: HTMLElement | null, point: { x: number; y: number }, armed: boolean): () => void {
  if (!card || !armed) return () => {};
  const surface = Array.from(document.querySelectorAll<HTMLElement>("[data-play-surface]"))
    .find((element) => {
      const rect = element.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0 && point.x >= rect.left && point.x <= rect.right
        && point.y >= rect.top && point.y <= rect.bottom;
    });
  if (!surface) return () => {};
  // A Set per marked element prevents one concurrent gesture clearing another.
  const owner = {};
  claim(card, owner);
  claim(surface, owner);
  return () => { release(card, owner); release(surface, owner); };
}
const owners = new WeakMap<HTMLElement, Set<object>>();
function claim(element: HTMLElement, owner: object): void {
  let set = owners.get(element);
  if (!set) { set = new Set(); owners.set(element, set); }
  set.add(owner);
  element.setAttribute("data-play-drag-over", "");
}
function release(element: HTMLElement, owner: object): void {
  const set = owners.get(element);
  set?.delete(owner);
  if (set?.size === 0) {
    owners.delete(element);
    element.removeAttribute("data-play-drag-over");
  }
}
