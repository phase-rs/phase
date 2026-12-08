// This module has no imports and reads the build define only inside a function
// body, so Node and the Playwright e2e specs (type-checked by
// tsconfig.node.json, which does not include vite-env.d.ts) can import it.
// The local declaration shadows the global one in vite-env.d.ts.
declare const __SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__: number;

/** Prefix width of the per-oracle printings shard family, as built from data-files.json. */
export function printingsShardPrefixWidth(): number {
  return __SCRYFALL_PRINTINGS_SHARD_PREFIX_WIDTH__;
}

/**
 * The shard that holds an oracle's printings list: the first `width`
 * characters of the oracle id, lowercased, or `null` when they are not `width`
 * lowercase hex digits (no shard can hold that id).
 *
 * data-files.json declares the shard family and its width once, as its
 * `scryfall-printings-shard-<prefix>.json` entries. The generator
 * (`scripts/gen-scryfall-printings.sh`) names each shard by the same lowercase
 * prefix; it lowercases with jq `ascii_downcase`, which agrees with
 * `toLowerCase()` on every prefix that can be accepted here, since only hex
 * prefixes are. The slice comes before the lowercase so a length-changing
 * lowercase mapping cannot shift the prefix.
 *
 * `width` defaults to the build's declared width and is read only when the
 * argument is omitted; callers outside a Vite build pass it explicitly.
 */
export function printingsShardKey(
  oracleId: string,
  width: number = printingsShardPrefixWidth(),
): string | null {
  const key = oracleId.slice(0, width).toLowerCase();
  return key.length === width && /^[0-9a-f]+$/.test(key) ? key : null;
}
