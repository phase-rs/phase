// This module has no imports and reads the build defines only inside function
// bodies, so vite.config.ts, Node and the Playwright e2e specs (type-checked by
// tsconfig.node.json, which does not include vite-env.d.ts) can import it.
// The local declarations shadow the global ones in vite-env.d.ts.
//
// It is the shard-key and prefix authority for every per-oracle shard family:
// the printings shards (`scryfall-printings-shard-<prefix>.json`) and the
// per-locale card-art shards (`scryfall-images.v2.<lng>.shard-<prefix>.json`).
// data-files.json declares each family, and so its prefix width, once, as its
// entries. vite.config.ts derives each width from there with the readers below
// and fails the build when a family is incomplete.
declare const __SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__: number;
declare const __SCRYFALL_IMAGES_LOCALE_SHARD_PREFIX_WIDTH__: number;

/** Prefix width of the per-oracle printings shard family, as built from data-files.json. */
export function printingsShardPrefixWidth(): number {
  return __SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__;
}

/**
 * Prefix width of the per-oracle locale card-art shard families, as built from
 * data-files.json. Every locale's family has this one width.
 */
export function localeArtShardPrefixWidth(): number {
  return __SCRYFALL_IMAGES_LOCALE_SHARD_PREFIX_WIDTH__;
}

/**
 * The shard of a family of prefix width `width` that holds an oracle id: the
 * first `width` characters of the id, lowercased, or `null` when they are not
 * `width` lowercase hex digits (no shard can hold that id).
 *
 * The printings generator lowercases with jq `ascii_downcase` and the
 * locale-art projector accepts only lowercase oracle ids; both agree with
 * `toLowerCase()` on every prefix that can be accepted here, since only hex
 * prefixes are. The slice comes before the lowercase so a length-changing
 * lowercase mapping cannot shift the prefix.
 */
export function oracleShardKey(oracleId: string, width: number): string | null {
  const key = oracleId.slice(0, width).toLowerCase();
  return key.length === width && /^[0-9a-f]+$/.test(key) ? key : null;
}

/**
 * The printings shard that holds an oracle's printings list: `oracleShardKey`
 * at the printings family's width. `width` defaults to the build's declared
 * width and is read only when the argument is omitted; callers outside a Vite
 * build pass it explicitly.
 */
export function printingsShardKey(
  oracleId: string,
  width: number = printingsShardPrefixWidth(),
): string | null {
  return oracleShardKey(oracleId, width);
}

/** Every prefix of a family of prefix width `width`: the `16 ** width` lowercase hex strings, in index order (which is lexicographic). */
export function shardFamilyPrefixes(width: number): string[] {
  return Array.from({ length: 16 ** width }, (_, index) => index.toString(16).padStart(width, "0"));
}

/**
 * The prefix width of a family listed as `prefixes`, or `null` unless they are
 * every lowercase hex prefix of one width exactly once. The count check runs
 * first, so a malformed long prefix never sizes the expected list.
 */
export function shardFamilyWidth(prefixes: readonly string[]): number | null {
  const sorted = [...prefixes].sort();
  const width = sorted[0]?.length ?? 0;
  return width === 0
    || sorted.length !== 16 ** width
    || shardFamilyPrefixes(width).some((prefix, index) => prefix !== sorted[index])
    ? null
    : width;
}

const PRINTINGS_SHARD_FILE = /^scryfall-printings-shard-([0-9a-f]+)\.json$/;
const LOCALE_ART_SHARD_FILE = /^scryfall-images\.v2\.([a-z]{2})\.shard-([0-9a-f]+)\.json$/;

/** The printings shard family's prefix width as a parsed data-files.json lists it, or `null` when that family is incomplete. */
export function printingsShardFamilyWidth(manifest: readonly string[]): number | null {
  return shardFamilyWidth(manifest.flatMap((filename) => PRINTINGS_SHARD_FILE.exec(filename)?.[1] ?? []));
}

/** The locales a parsed data-files.json lists a card-art shard family for, and the families' one prefix width. */
export interface LocaleArtShardFamilies {
  locales: string[];
  width: number;
}

/**
 * The locale card-art shard families a parsed data-files.json lists, or `null`
 * unless it lists at least one and every listed locale's family is complete at
 * the same width. The whole per-locale maps (`scryfall-images.v2.<lng>.json`)
 * are not shards and do not count.
 */
export function localeArtShardFamilies(manifest: readonly string[]): LocaleArtShardFamilies | null {
  const prefixes = new Map<string, string[]>();
  for (const filename of manifest) {
    const match = LOCALE_ART_SHARD_FILE.exec(filename);
    if (match) prefixes.set(match[1], [...(prefixes.get(match[1]) ?? []), match[2]]);
  }
  const widths = new Set([...prefixes.values()].map(shardFamilyWidth));
  const [width] = widths;
  return widths.size === 1 && typeof width === "number" ? { locales: [...prefixes.keys()].sort(), width } : null;
}
