import type { ObjectId } from "../../adapter/types.ts";
import type { Point } from "../../animation/presenters/types.ts";
import { paintedSwing, travellingCard } from "./CardSlamAnimation.tsx";
import { permanentSurface } from "./cardVfx/cardAnchors.ts";

/** Where a card on the battlefield is drawn this frame: its swing's copy, or itself. */
export function cardCentre(id: ObjectId): Point | null {
  const flying = travellingCard(id);
  if (flying) return { x: flying.x, y: flying.y };
  const card = permanentSurface(id);
  const box = card && paintedSwing(card).getBoundingClientRect();
  return box && box.width > 0 ? { x: box.x + box.width / 2, y: box.y + box.height / 2 } : null;
}
