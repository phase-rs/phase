/** Shared palette, weights, endpoints and focus treatment for combat arrows. */

export type ArrowTone = "attack" | "block";

export const ARROW_TONE_COLORS: Record<ArrowTone, string> = {
  attack: "#fb923c",
  block: "#38bdf8",
};

/** Filled head. Its marker uses `markerUnits="strokeWidth"`, so every number
 *  here is in stroke widths and the head scales with both the line and the
 *  screen's `--screen-scale` (which scales the stroke). The head is 6 line
 *  widths across (about 36px at the 6px concerning stroke) and 5 long; the
 *  reference point sits 0.8 strokes behind the tip, so the stem runs into the
 *  head past the notch and the pointed tip projects past the round line cap. */
export const ARROW_HEAD_TIP_X = 5;
export const ARROW_HEAD_PATH = `M0,0 L${ARROW_HEAD_TIP_X},3 L0,6 L1.4,3 Z`;
export const ARROW_HEAD_MARKER_WIDTH = 5.2;
export const ARROW_HEAD_MARKER_HEIGHT = 6;
export const ARROW_HEAD_REF_X = 4.2;
export const ARROW_HEAD_REF_Y = 3;
/** How far the head tip sits past the path's endpoint, in stroke widths. The
 *  marker reference point is placed at the path end, so the visible tip reaches
 *  this much farther along the end tangent. */
export const ARROW_HEAD_TIP_PROJECTION = ARROW_HEAD_TIP_X - ARROW_HEAD_REF_X;

/** Main's combat arrow core: 2.5px for an arrow that concerns the viewer, 2px
 *  otherwise, at scale 1. Both multiply by the screen scale at the call site,
 *  so the arrow keeps its weight relative to the cards from 1024 to 4K. */
export const ARROW_CONCERNING_WIDTH = 2.5;
export const ARROW_QUIET_WIDTH = 2;
/** The dark edge under the line: about one core width in all, so the arrow
 *  stays a thin bright line with a soft edge on card art. */
export const ARROW_UNDER_STROKE_EXTRA = 2;
export const ARROW_UNDER_STROKE_OPACITY = 0.65;

export const ARROW_BLOCKED_DASH = "9 7";
export const ARROW_BLOCKED_OPACITY = 0.6;
/** An arrow that steps back while the player examines another card's arrows. */
export const ARROW_DIMMED_OPACITY = 0.3;

export const ARROW_FLOW_DASH = "2 22";
export const ARROW_FLOW_WIDTH = 0.8;
export const ARROW_FLOW_OPACITY = 0.75;

/** Soft halo in the line's own colour, scaled by the caller. */
export const ARROW_GLOW_FILTER = (color: string, scale = 1) => `drop-shadow(0 0 ${2 * scale}px ${color})`;

/** How far the visible arrowhead tip stops short of the surface it points at,
 *  in screen pixels at scale 1. Callers scale this with the screen scale and
 *  pull the path end back by `ARROW_HEAD_TIP_PROJECTION * strokeWidth` more so
 *  the tip itself keeps this gap at every scale. */
export const ARROW_ENDPOINT_GAP = 6;

/** What the pointer or keyboard focus currently rests on. A stack entry carries
 *  both `data-stack-entry` and `data-object-id`, and both resolve to the object
 *  identity this rule compares against. `ids` lists every object a grouped
 *  surface (collapsed pile, grouped stack entry) stands for, so a hidden member
 *  keeps its arrow lit while its representative is hovered. */
export type ArrowFocusTarget =
  | { kind: "object"; id: string; ids?: readonly string[] }
  | { kind: "player"; id: string };

export interface ArrowEndpoints {
  objectIds?: readonly (number | string)[];
  playerIds?: readonly (number | string)[];
}

/** True when an arrow is attached to the focused card, HUD or stack entry and
 *  must therefore stay legible while every unattached arrow dims. */
export function arrowAttachedToFocus(
  focus: ArrowFocusTarget | null,
  endpoints: ArrowEndpoints,
): boolean {
  if (focus == null) return false;
  if (focus.kind === "player") {
    return (endpoints.playerIds ?? []).some((id) => String(id) === focus.id);
  }
  const focusIds = focus.ids ?? [focus.id];
  return (endpoints.objectIds ?? []).some((id) => focusIds.includes(String(id)));
}

/** True when a focus exists and this arrow is not attached to it. */
export function arrowIsDimmed(
  focus: ArrowFocusTarget | null,
  endpoints: ArrowEndpoints,
): boolean {
  return focus != null && !arrowAttachedToFocus(focus, endpoints);
}
