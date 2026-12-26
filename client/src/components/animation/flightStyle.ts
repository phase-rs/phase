type FlightStyle = "left" | "top" | "width" | "height" | "transform" | "visibility" |
  "opacity" | "filter" | "clipPath" | "borderRadius" | "display";

const painted = new WeakMap<HTMLElement, Partial<Record<FlightStyle, string>>>();

/** Use for inline properties owned by the flight painter. The CSSOM may normalize the input. */
export function setFlightStyle(el: HTMLElement, property: FlightStyle, value: string): void {
  let previous = painted.get(el);
  if (!previous) {
    previous = {};
    painted.set(el, previous);
  }
  if (previous[property] === value) return;
  previous[property] = value;
  if (el.style[property] !== value) el.style[property] = value;
}
