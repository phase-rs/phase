import type { DraftPlayerView } from "../adapter/draft-adapter";

/** How many copies of each instance id the pool holds. */
export function poolMultiplicity(pool: DraftPlayerView["pool"]): Map<string, number> {
  const counts = new Map<string, number>();
  for (const card of pool) counts.set(card.instance_id, (counts.get(card.instance_id) ?? 0) + 1);
  return counts;
}

/**
 * The ids the pool gained, each going from absent to exactly one copy; `null`
 * when any id changed in another way.
 */
export function exactAddedIds(
  before: ReadonlyMap<string, number>,
  after: ReadonlyMap<string, number>,
): string[] | null {
  const added: string[] = [];
  for (const instanceId of new Set([...before.keys(), ...after.keys()])) {
    const previous = before.get(instanceId) ?? 0;
    const current = after.get(instanceId) ?? 0;
    if (current === previous) continue;
    if (previous !== 0 || current !== 1) return null;
    added.push(instanceId);
  }
  return added;
}

/**
 * Whether the pool moved exactly as one accepted selection moves it: each
 * `picked` id from absent to one copy, each `returned` id from one copy to
 * absent, and every other id unchanged. `returned` is the draft-effect cards
 * the selection used, which leave the pool: Cogwork Librarian, "If you do, put
 * this card into that booster pack."
 */
export function acknowledgesSelection(
  before: ReadonlyMap<string, number>,
  after: ReadonlyMap<string, number>,
  picked: readonly string[],
  returned: readonly string[],
): boolean {
  for (const instanceId of new Set([...before.keys(), ...after.keys(), ...picked, ...returned])) {
    const previous = before.get(instanceId) ?? 0;
    const current = after.get(instanceId) ?? 0;
    const expected = picked.includes(instanceId)
      ? previous === 0 && current === 1
      : returned.includes(instanceId)
        ? previous === 1 && current === 0
        : previous === current;
    if (!expected) return false;
  }
  return true;
}
