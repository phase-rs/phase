// Shared printings test data (one printings map served as the full catalog and
// as every per-oracle shard). Importable from vitest and from the Playwright
// e2e specs (type-checked by tsconfig.node.json): its only import is the
// import-free shard key module, and it reads no build define at module level.
import { printingsShardKey, printingsShardPrefixWidth } from "../printingsShard.ts";

const FULL_CATALOG_FILE = "scryfall-printings.json";
const SHARD_FILE = /^scryfall-printings-shard-([0-9a-f]+)\.json$/;

type PrintingsFixture = Readonly<Record<string, readonly unknown[]>>;

function shardKeyOf(oracleId: string, width: number): string {
  const key = printingsShardKey(oracleId, width);
  if (key === null) {
    throw new Error(`printings fixture key ${oracleId} has no shard; use the card's real Oracle id`);
  }
  return key;
}

/**
 * The body a printings file serves for `printings`: the map itself for
 * `scryfall-printings.json`, the entries whose shard key at `width` is `<p>`
 * for `scryfall-printings-shard-<p>.json` (a family prefix of `width` hex
 * digits; `{}` when none), and `undefined` for any other file name. The shard
 * partition uses the production `printingsShardKey`; a key that no shard can
 * hold throws, so the full catalog and the shards always agree.
 */
export function printingsFixtureBody(
  printings: PrintingsFixture,
  fileName: string,
  width: number,
): unknown {
  const shard = SHARD_FILE.exec(fileName)?.[1];
  const isShard = shard !== undefined && shard.length === width;
  if (fileName !== FULL_CATALOG_FILE && !isShard) return undefined;
  const keys = Object.keys(printings).map((oracleId) => [oracleId, shardKeyOf(oracleId, width)] as const);
  if (!isShard) return printings;
  return Object.fromEntries(
    keys.filter(([, key]) => key === shard).map(([oracleId]) => [oracleId, printings[oracleId]]),
  );
}

/**
 * The shard prefix width declared by a parsed data-files.json: the prefix
 * length of its `scryfall-printings-shard-<p>.json` entries.
 */
export function printingsFixtureWidth(manifest: readonly string[]): number {
  for (const fileName of manifest) {
    const shard = SHARD_FILE.exec(fileName)?.[1];
    if (shard !== undefined) return shard.length;
  }
  throw new Error("data-files.json lists no scryfall-printings-shard-<prefix>.json entry");
}

/**
 * Vitest wrapper: a `Response` carrying `printingsFixtureBody` for the last
 * path segment of `url`, or `undefined` when that file is not a printings
 * file. `width` defaults to the build's declared width.
 */
export function printingsFixtureResponse(
  printings: PrintingsFixture,
  url: string,
  width: number = printingsShardPrefixWidth(),
): Response | undefined {
  const fileName = new URL(url, "http://localhost").pathname.split("/").pop() ?? "";
  const body = printingsFixtureBody(printings, fileName, width);
  return body === undefined ? undefined : new Response(JSON.stringify(body));
}

/**
 * A `fetch` implementation that answers printings files from `printings` and
 * delegates every other request to `fallback` (404 without one).
 */
export function printingsFixtureFetch(
  printings: PrintingsFixture,
  fallback?: (url: string) => Response | Promise<Response>,
): (input: string | URL | Request) => Promise<Response> {
  return async (input) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const response = printingsFixtureResponse(printings, url);
    if (response) return response;
    return fallback ? fallback(url) : new Response(null, { status: 404 });
  };
}
