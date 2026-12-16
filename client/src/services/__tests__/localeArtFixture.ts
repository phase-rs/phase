// Shared locale-art test data: per-oracle art served as every locale shard, partitioned with
// the production key function. Only `../printingsShard.ts` is imported.
import { localeArtShardPrefixWidth, oracleShardKey } from "../printingsShard.ts";

const SHARD_FILE = /^scryfall-images\.v2\.([a-z]{2})\.shard-([0-9a-f]+)\.json$/;

/** Oracle id → English printing id → localized entry (the shard body's shape, unpartitioned). */
export type LocaleArtFixture = Readonly<Record<string, Readonly<Record<string, unknown>>>>;

/**
 * The body `scryfall-images.v2.<lng>.shard-<p>.json` serves: the oracles of `art` (or `art(lng)`)
 * whose shard key at `width` is `<p>`, `{}` when none; `undefined` for any other file. An oracle
 * id no shard can hold throws.
 */
export function localeArtFixtureBody(
  art: LocaleArtFixture | ((lang: string) => LocaleArtFixture),
  fileName: string,
  width: number,
): unknown {
  const match = SHARD_FILE.exec(fileName);
  if (!match || match[2].length !== width) return undefined;
  const [, lang, shard] = match;
  const byOracle = typeof art === "function" ? art(lang) : art;
  return Object.fromEntries(Object.entries(byOracle).filter(([oracleId]) => {
    const key = oracleShardKey(oracleId, width);
    if (key === null) throw new Error(`locale art fixture key ${oracleId} has no shard; use the card's real Oracle id`);
    return key === shard;
  }));
}

/** Vitest wrapper: a `Response` for the last path segment of `url` (query ignored), or `undefined`. */
export function localeArtFixtureResponse(
  art: LocaleArtFixture | ((lang: string) => LocaleArtFixture),
  url: string,
  width: number = localeArtShardPrefixWidth(),
): Response | undefined {
  const fileName = new URL(url, "http://localhost").pathname.split("/").pop() ?? "";
  const body = localeArtFixtureBody(art, fileName, width);
  return body === undefined ? undefined : new Response(JSON.stringify(body));
}
