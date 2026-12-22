/**
 * Whether a mouse is over the page now, as far as it is known: a finger in use, or a mouse
 * that has left the window, means there is none. A finger counts from its first lift: what
 * takes the pointer must not change between the parts of one press. Before the first pointer event the device
 * decides: one with nothing that hovers has no mouse.
 */
let isHovering = !(typeof window !== "undefined" && window.matchMedia?.("(any-hover: none)")?.matches);
const subscribers = new Set<() => void>();
let listening: AbortController | null = null;

function set(next: boolean) {
  if (next === isHovering) return;
  isHovering = next;
  for (const notify of subscribers) notify();
}

export function isMouseHovering(): boolean {
  return isHovering;
}

/** Follows the pointer in use while anything asks. For `useSyncExternalStore`. */
export function subscribeMouseHovering(notify: () => void): () => void {
  subscribers.add(notify);
  if (!listening) {
    listening = new AbortController();
    const options = { capture: true, passive: true, signal: listening.signal };
    const hovers = (event: PointerEvent) => {
      if (event.pointerType !== "touch") set(true);
    };
    const lifted = (event: PointerEvent) => {
      if (event.pointerType === "touch") set(false);
    };
    for (const type of ["pointerover", "pointermove"] as const) window.addEventListener(type, hovers, options);
    for (const type of ["pointerup", "pointercancel"] as const) window.addEventListener(type, lifted, options);
    window.addEventListener("pointerout", (event) => {
      if (event.pointerType !== "touch" && event.relatedTarget === null) set(false);
    }, options);
  }
  return () => {
    subscribers.delete(notify);
    if (subscribers.size > 0) return;
    listening?.abort();
    listening = null;
  };
}
