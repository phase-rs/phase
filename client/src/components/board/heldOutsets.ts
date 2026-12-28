import { decorationScale } from "../../utils/screenScale.ts";

export interface Outsets {
  left: number; right: number; top: number; bottom: number;
  /** Paint already reserved by PermanentCard's fan/exile margins, not padding to add a second time. */
  flowRight?: number;
  flowBottom?: number;
}
export const NO_OUTSETS: Outsets = { left: 0, right: 0, top: 0, bottom: 0 };

/** Inline room fanned attachments paint: each card's reserve at the decoration scale its margin is laid out at. */
export function fanRoom(cards: Iterable<HTMLElement>): number {
  let room = 0;
  for (const card of cards) {
    if (card.dataset.fanReserve && card.dataset.fanDown === undefined) room += Number(card.dataset.fanReserve) * decorationScale(card);
  }
  return room;
}

/** Hover lift and revealed controls must not move the card out from under the pointer. */
export function keepHeldOutsets(
  previous: ReadonlyMap<number, Outsets>,
  measured: ReadonlyMap<number, Outsets>,
  held: ReadonlySet<number>,
): Map<number, Outsets> {
  const next = new Map(measured);
  for (const id of held) {
    const rest = previous.get(id);
    const current = measured.get(id);
    if (rest && rest.flowRight === current?.flowRight && rest.flowBottom === current?.flowBottom) {
      next.set(id, rest);
    } else if (rest || current?.flowRight || current?.flowBottom) {
      // Hover lift is not layout demand; a selected attachment fan still is.
      const out = { ...(rest ?? NO_OUTSETS) };
      if (current?.flowRight) out.flowRight = current.flowRight;
      else delete out.flowRight;
      if (current?.flowBottom) out.flowBottom = current.flowBottom;
      else delete out.flowBottom;
      next.set(id, out);
    } else next.delete(id);
  }
  return next;
}
