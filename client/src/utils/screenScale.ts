/** Pixel ceilings grow with the tighter viewport axis above 1920×1080. */
export function screenScale(): number {
  if (typeof window === "undefined") return 1;
  return Math.max(1, Math.min(window.innerWidth / 1920, window.innerHeight / 1080));
}

/** The scale an element's badges and peeks paint at: the number behind CSS's `var(--deco-scale, var(--screen-scale))`. */
export function decorationScale(element: Element): number {
  const style = getComputedStyle(element);
  return Number.parseFloat(style.getPropertyValue("--deco-scale"))
    || Number.parseFloat(style.getPropertyValue("--screen-scale"))
    || 1;
}

/** A background tab may resume without receiving intermediate resize events. */
export function observeViewportSize(measure: () => void): () => void {
  const resume = () => {
    if (!document.hidden) measure();
  };
  measure();
  window.addEventListener("resize", measure);
  document.addEventListener("visibilitychange", resume);
  return () => {
    window.removeEventListener("resize", measure);
    document.removeEventListener("visibilitychange", resume);
  };
}
