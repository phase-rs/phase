/** An arrow that steps back while the player looks closely at another card's. */
export const ARROW_DIMMED_OPACITY = 0.3;
/** An arrow of a spell or ability that waits below another on the stack. */
export const ARROW_WAITING_OPACITY = 0.35;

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
