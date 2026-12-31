/**
 * Lowercased copies of name lists, keyed by list identity. Name lists are
 * immutable once loaded (`getCardNames` hands every caller the same array), so
 * each list is lowercased once rather than on every keystroke.
 */
const lowercasedLists = new WeakMap<readonly string[], readonly string[]>();

function lowercased(names: readonly string[]): readonly string[] {
  let lower = lowercasedLists.get(names);
  if (!lower) {
    lower = names.map((name) => name.toLowerCase());
    lowercasedLists.set(names, lower);
  }
  return lower;
}

/**
 * Case-insensitive name search for autocomplete lists.
 *
 * Returns at most `max` names: every name that starts with `query` (in list
 * order), then names that merely contain it (in list order). A name that
 * contains the query can never displace one that starts with it, so scanning
 * stops early only once `max` prefix matches are in hand.
 */
export function searchNames(
  names: readonly string[],
  query: string,
  max: number,
): string[] {
  const needle = query.toLowerCase();
  const lower = lowercased(names);
  const prefix: string[] = [];
  const substring: string[] = [];
  for (let i = 0; i < names.length && prefix.length < max; i++) {
    const name = lower[i];
    if (name.startsWith(needle)) {
      prefix.push(names[i]);
    } else if (substring.length < max && name.includes(needle)) {
      substring.push(names[i]);
    }
  }
  return [...prefix, ...substring].slice(0, max);
}
