interface LocaleListFormatter {
  format(values: readonly string[]): string;
}

type IntlWithListFormat = typeof Intl & {
  ListFormat: new (
    locales?: string | readonly string[],
    options?: { style: "long"; type: "conjunction" },
  ) => LocaleListFormatter;
};

/**
 * Each seat's name, with its seat added if it matches another player's name or
 * seat label. `table` names every seat.
 */
export function distinctSeatNames(
  seats: readonly number[],
  table: ReadonlyMap<number, string>,
  withSeat: (name: string, seat: number) => string,
): string[] {
  const labelKey = (name: string) => name.replace(/[ \t\r\n]+/g, " ");
  const names = Array.from(table.values(), labelKey);
  const qualify = new Set(names.filter((name, index) => names.indexOf(name) !== index));
  for (const name of qualify) {
    for (const [seat, raw] of table) if (labelKey(raw) === name) qualify.add(labelKey(withSeat(raw, seat)));
  }
  return seats.map((seat) => {
    const name = table.get(seat) ?? "";
    return qualify.has(labelKey(name)) ? withSeat(name, seat) : name;
  });
}

/**
 * Join seat labels with the locale's own conjunction ("Alice and Bob",
 * "Alice und Bob", "Alice、Bob"). Display formatting only — the seats and their
 * order come from the engine; this adds no game logic.
 */
export function joinSeatNames(names: readonly string[], language: string): string {
  const [first] = names;
  if (first === undefined) return "";
  if (names.length === 1) return first;
  return new (Intl as IntlWithListFormat).ListFormat(language, {
    style: "long",
    type: "conjunction",
  }).format(names);
}
