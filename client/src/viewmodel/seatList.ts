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
 * Each seat's name, with its seat added where another player at the table has the
 * same name: the server lets two players use one. A chosen name can also read like
 * another seat's label, or like one of the `taken` labels shown beside it, so those
 * count too. `table` names every seat.
 */
export function distinctSeatNames(
  seats: readonly number[],
  table: ReadonlyMap<number, string>,
  withSeat: (name: string, seat: number) => string,
  taken: readonly string[] = [],
): string[] {
  return seats.map((seat) => {
    const name = table.get(seat) ?? "";
    const clash = taken.includes(name) || Array.from(table).some(
      ([other, theirs]) => other !== seat && (theirs === name || withSeat(theirs, other) === name),
    );
    return clash ? withSeat(name, seat) : name;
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
