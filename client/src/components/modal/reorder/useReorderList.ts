import { useCallback, useState } from "react";

/** Checks index bounds and any move restriction supplied by the prompt. */
export function canReorder(
  from: number,
  to: number,
  length: number,
  allowMove?: (from: number, to: number) => boolean,
) {
  return Number.isInteger(from) && Number.isInteger(to) &&
    from >= 0 && from < length && to >= 0 && to < length &&
    (!allowMove || allowMove(from, to));
}

/**
 * Keeps a local permutation for full-list prompts, including trigger and library orders.
 * The caller seeds or resets the list and submits the finished order.
 */
export function useReorderList<T>(
  initial: T[] | (() => T[]),
  allowMove?: (from: number, to: number) => boolean,
) {
  const [order, setOrder] = useState(initial);
  const canMove = useCallback(
    (from: number, to: number) => canReorder(from, to, order.length, allowMove),
    [order.length, allowMove],
  );
  const move = useCallback((from: number, to: number) => {
    setOrder((current) => {
      if (from === to || !canReorder(from, to, current.length, allowMove)) return current;
      return moveReorderItem(current, from, to);
    });
  }, [allowMove]);
  return { order, setOrder, canMove, move };
}

/** Moves an item between validated indices in a copy of the caller’s order. */
export function moveReorderItem<T>(order: T[], from: number, to: number): T[] {
  const next = order.slice();
  const [item] = next.splice(from, 1);
  next.splice(to, 0, item);
  return next;
}

/** Checks that a proposed order still contains the current selection of unique items. */
export function isReorderOf<T>(current: T[], next: T[]): boolean {
  return current.length === next.length && current.every((item) => next.includes(item));
}
