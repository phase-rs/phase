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
