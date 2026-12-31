import { existsSync } from "node:fs";
import { readdir, readFile } from "node:fs/promises";
import { resolve } from "node:path";

/**
 * Location of the committed integration card fixture: a directory of JSON Lines
 * shards (`a.jsonl` .. `z.jsonl`, `_digits.jsonl`, `_other.jsonl`), one
 * `{"key":...,"card":...}` record per line. This module is the one place the
 * client tests learn that layout; the Rust side is
 * `crates/engine/src/database/integration_fixture.rs`.
 */
export const INTEGRATION_CARDS_PATH = resolve(
  __dirname,
  "../../../../crates/engine/tests/fixtures/integration_cards",
);

/** Whether the committed fixture is present in this checkout. */
export function integrationCardsExist(): boolean {
  return existsSync(INTEGRATION_CARDS_PATH);
}

/** The fixture's records in file order, by lowercase card name: the parsed card and the line it stands on. */
async function readRecords(): Promise<Map<string, { card: unknown; line: string }>> {
  const names = (await readdir(INTEGRATION_CARDS_PATH)).filter((name) => name.endsWith(".jsonl")).sort();
  const records = new Map<string, { card: unknown; line: string }>();
  for (const name of names) {
    const text = await readFile(resolve(INTEGRATION_CARDS_PATH, name), "utf8");
    for (const [index, line] of text.split("\n").entries()) {
      if (line.trim() === "") continue;
      const { key, card } = JSON.parse(line) as { key: string; card: unknown };
      if (records.has(key)) throw new Error(`${name}:${index + 1}: duplicate key ${key}`);
      records.set(key, { card, line: line.trim() });
    }
  }
  return records;
}

/** The fixture's cards, keyed by lowercase card name. */
export async function readIntegrationCards(): Promise<Record<string, unknown>> {
  const cards: Record<string, unknown> = {};
  for (const [key, { card }] of await readRecords()) cards[key] = card;
  return cards;
}

/**
 * The fixture as one JSON object text (`{"<key>":<card>,...}`), made of each card's own text: a u64 such as
 * 18446744073709551615 does not survive `JSON.parse` + `JSON.stringify`, and the engine then rejects the card.
 */
export async function readIntegrationCardsJson(): Promise<string> {
  const cards = Array.from(await readRecords(), ([key, { line }]) =>
    `${JSON.stringify(key)}:${line.slice(line.indexOf('"card":') + '"card":'.length, -1)}`);
  return `{${cards.join(",")}}`;
}
