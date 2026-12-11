import { EXPANDED_GROUPS } from "../config/expandedGroups";

/** A group of editions a Limited Expanded deck may mix; `id` is its first edition's code. */
export interface EditionGroup {
  id: string;
  /** Editions of the group that exist in the card data, in the table's order. */
  editions: readonly string[];
}

const GROUP_OF_EDITION: ReadonlyMap<string, readonly string[]> = new Map(
  EXPANDED_GROUPS.flatMap((group) => group.map((code) => [code, group] as const)),
);

/** The id of the group of `setCode`; an edition in no group is a group of its own. */
export function groupIdOf(setCode: string): string {
  return GROUP_OF_EDITION.get(setCode)?.[0] ?? setCode;
}

/** The editions that share a group with `setCode` (itself included). */
export function groupEditionsOf(setCode: string): readonly string[] {
  return GROUP_OF_EDITION.get(setCode) ?? [setCode];
}

/**
 * Every group among `available` editions, each holding only the editions that are available, in
 * order of first appearance. A group whose editions are all missing does not appear.
 */
export function groupsOf(available: readonly string[]): EditionGroup[] {
  const groups = new Map<string, string[]>();
  for (const code of available) {
    const id = groupIdOf(code);
    const members = groups.get(id) ?? [];
    if (!members.includes(code)) members.push(code);
    groups.set(id, members);
  }
  return [...groups].map(([id, editions]) => ({ id, editions: groupEditionsOf(id).filter((code) => editions.includes(code)) }));
}
