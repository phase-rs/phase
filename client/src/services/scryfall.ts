import type { CardPrinting, GameFormat, TokenImageRef } from "../adapter/types";
import { formatMetadata } from "../data/formatRegistry";
import type { CardImageSource, ImageRungs } from "./visualPacks/types.ts";
import { localeArtShardPrefixWidth, oracleShardKey, printingsShardKey, printingsShardPrefixWidth, shardFamilyPrefixes } from "./printingsShard.ts";

export { printingsShardKey };

/** How a face is printed, as emitted per face by `scripts/gen-scryfall-images.sh`. */
type FaceOrientation = "landscape" | "portrait";

interface ScryfallImageFace {
  small?: string | null;
  normal?: string | null;
  art_crop?: string | null;
  /** Absent in data generated before the field existed; see `isSidewaysFace`. */
  orientation?: FaceOrientation;
}

interface ScryfallDataEntry {
  oracle_id: string;
  /** Lowercased face names in Scryfall's `card_faces` order; one entry for
   * single-faced cards. Used to resolve `faceIndex` from an engine-reported
   * `printed_ref.face_name`. */
  face_names: string[];
  faces: ScryfallImageFace[];
  layout?: string;
  name: string;
  mana_cost: string;
  cmc: number;
  type_line: string;
  colors: string[];
  color_identity: string[];
  keywords: string[];
  /**
   * Emitted only for `token:` entries by `scripts/gen-scryfall-images.sh`
   * (P/T as printed, so `"*"`-valued printings stay distinguishable).
   * Read by the local token-hit validator — never a card lookup key.
   */
  power?: string | null;
  toughness?: string | null;
  oracle_text?: string | null;
}

/**
 * Scryfall's default MTG card back image.
 *
 * Scryfall identifies the generic MTG card back with a fixed ID
 * (`0aeebaf5-8c7d-4636-9e82-8c27447861f7`) served from the `backs.scryfall.io`
 * CDN subdomain. This URL is stable across Scryfall versions — it is not
 * regenerated with each bulk data refresh, so it lives here as a constant
 * rather than in `scryfall-data.json`.
 *
 * Hotlinking (rather than bundling a `card-back.png`) keeps the repo free of
 * WotC-copyrighted raster assets; the user's browser fetches directly from
 * Scryfall at runtime, matching the pattern used for every other card image.
 */
export const CARD_BACK_URL =
  "https://backs.scryfall.io/normal/0/a/0aeebaf5-8c7d-4636-9e82-8c27447861f7.jpg";

declare const manaSymbolShardBrand: unique symbol;
/** A mana shard string admitted by the finite Scryfall card-symbol catalog. */
export type ManaSymbolShard = string & { readonly [manaSymbolShardBrand]: true };

/**
 * The catalog below is the COMPLETE set published by Scryfall's `/symbology`
 * endpoint — all 84 symbols, every one of which has an SVG asset.
 *
 * "Complete" is the definition on purpose, rather than "the ones we happen to
 * have needed". A symbol missing from here is not merely un-rendered: it is
 * also never installed by `coreDescriptors()`, so it breaks offline in exactly
 * the way this catalog exists to prevent. `manaSymbolCatalog.test.ts` pins the
 * full expected set against an independently-authored literal, because a test
 * that derives its expectation from `MANA_SYMBOL_SHARDS` cannot see an omission.
 */
const SINGLE_MANA_SYMBOL_SHARDS = [
  "W", "U", "B", "R", "G", "C", "S", "T", "Q", "E", "P", "X", "Y", "Z", "A", "∞", "½", "CHAOS",
  // One colored mana or two life, one-half white/red mana, one mana from a
  // legendary source, one potential land drop, planeswalker, ticket counter.
  "H", "HW", "HR", "L", "D", "PW", "TK",
] as const;
const COMPOSITE_MANA_SYMBOL_SHARDS = [
  "W/U", "W/B", "U/B", "U/R", "B/R", "B/G", "R/W", "R/G", "G/W", "G/U",
  "2/W", "2/U", "2/B", "2/R", "2/G",
  "W/P", "U/P", "B/P", "R/P", "G/P",
  "W/U/P", "W/B/P", "U/B/P", "U/R/P", "B/R/P", "B/G/P", "R/W/P", "R/G/P", "G/W/P", "G/U/P",
  "C/W", "C/U", "C/B", "C/R", "C/G",
  // Colorless Phyrexian: one colorless mana or two life.
  "C/P",
] as const;
const FINITE_NUMERIC_MANA_SYMBOL_SHARDS: readonly string[] = [
  ...Array.from({ length: 21 }, (_, value) => String(value)),
  "100",
  "1000000",
];
const MANA_SYMBOL_SHARD_SET = new Set<string>([
  ...SINGLE_MANA_SYMBOL_SHARDS,
  ...COMPOSITE_MANA_SYMBOL_SHARDS,
  ...FINITE_NUMERIC_MANA_SYMBOL_SHARDS,
]);

/** True when `shard` has a corresponding Scryfall card-symbol SVG. */
export function isManaSymbolShard(shard: string): shard is ManaSymbolShard {
  return MANA_SYMBOL_SHARD_SET.has(shard);
}

/** Every admitted mana shard, for callers that must enumerate the whole
 *  finite catalog (e.g. pre-caching every symbol for offline play). */
export const MANA_SYMBOL_SHARDS: readonly ManaSymbolShard[] =
  Array.from(MANA_SYMBOL_SHARD_SET) as ManaSymbolShard[];

/** The URL- and asset-key-safe code for an admitted mana shard: strips the
 *  hybrid/Phyrexian slash separators and spells out the two symbols with no
 *  ASCII representation, matching Scryfall's `card-symbols` filenames. Also
 *  usable verbatim as an `[A-Za-z0-9_-]+` visual-pack asset-key suffix. */
export function manaSymbolCode(shard: string): string {
  return shard === "∞"
    ? "INFINITY"
    : shard === "½"
      ? "HALF"
      : shard.replace(/\//g, "");
}

/** Build the authoritative Scryfall source URL for an admitted mana shard. */
export function manaSymbolSourceUrl(shard: string): string {
  return `https://svgs.scryfall.io/card-symbols/${encodeURIComponent(manaSymbolCode(shard))}.svg`;
}

export interface PrintingEntry {
  id: string;
  set: string;
  set_name: string;
  collector_number: string;
  finishes?: string[];
  promo_types?: string[];
  games?: string[];
  frame?: string | null;
  released_at: string;
  border_color: string;
  frame_effects: string[];
  full_art: boolean;
  faces: ScryfallImageFace[];
}

export type FinishPrintingEntry = Pick<PrintingEntry, "set" | "collector_number" | "finishes" | "promo_types" | "games" | "frame">;

/** `scryfall-data.json`, keyed by lowercased Oracle id, card name and front-face
 * name, plus `token:<name>` for tokens. After `admitScryfallDataMap`, the keys of
 * one Oracle may share one entry object; entries are read-only. */
type ScryfallDataMap = Record<string, ScryfallDataEntry>;
type PrintingsDataMap = Record<string, PrintingEntry[]>;
/** Token-images entries; `oracle_id` is null for a token Scryfall gives no oracle (e.g. Mechtitan's `scryfall:` entry). */
type TokenImagesDataMap = Record<string, Omit<ScryfallDataEntry, "oracle_id"> & {
  oracle_id: string | null;
  scryfall_id: string;
  layout: string;
}>;

let scryfallDataPromise: Promise<ScryfallDataMap | null> | null = null;
let scryfallDataResolved: ScryfallDataMap | null = null;
/** Maps diacritic-folded lowercase names to canonical scryfall-data keys. */
let scryfallFoldedNameIndex: Map<string, string> | null = null;
let printingsDataPromise: Promise<PrintingsDataMap | null> | null = null;
let tokenImagesDataPromise: Promise<TokenImagesDataMap | null> | null = null;
let scryfallQueue: Promise<void> = Promise.resolve();

function isNonEmptyRecord(value: unknown): value is Record<string, unknown> {
  return value !== null
    && typeof value === "object"
    && !Array.isArray(value)
    && Object.keys(value).length > 0;
}

function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((entry) => typeof entry === "string");
}

function isScryfallImageFace(value: unknown): value is ScryfallImageFace {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const face = value as ScryfallImageFace;
  return (face.small === undefined || face.small === null || typeof face.small === "string")
    && (face.normal === undefined || face.normal === null || typeof face.normal === "string")
    && (face.art_crop === undefined || face.art_crop === null || typeof face.art_crop === "string")
    && (face.orientation === undefined || face.orientation === "landscape" || face.orientation === "portrait");
}

function isScryfallDataEntry(value: unknown): value is ScryfallDataEntry {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const entry = value as Partial<ScryfallDataEntry>;
  return typeof entry.oracle_id === "string"
    && typeof entry.name === "string"
    && typeof entry.mana_cost === "string"
    && typeof entry.cmc === "number"
    && typeof entry.type_line === "string"
    && isStringArray(entry.face_names)
    && isStringArray(entry.colors)
    && isStringArray(entry.color_identity)
    && isStringArray(entry.keywords)
    && (entry.layout === undefined || typeof entry.layout === "string")
    && Array.isArray(entry.faces)
    && entry.faces.length > 0
    && entry.faces.every(isScryfallImageFace);
}

function isScryfallDataMap(value: unknown): value is ScryfallDataMap {
  return isNonEmptyRecord(value) && Object.values(value).every(isScryfallDataEntry);
}

/**
 * Structural equality of two values as `JSON.parse` produces them: equal
 * primitives, or two arrays / two plain objects with the same keys in the same
 * order and equal values. Key order counts, so a value substituted for an equal
 * one is indistinguishable even to `Object.keys` and `JSON.stringify`.
 */
function jsonValuesEqual(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (a === null || b === null || typeof a !== "object" || typeof b !== "object") return false;
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  const aKeys = Object.keys(a);
  const bKeys = Object.keys(b);
  if (aKeys.length !== bKeys.length) return false;
  for (let index = 0; index < aKeys.length; index += 1) {
    const key = aKeys[index];
    if (key !== bKeys[index]) return false;
    if (!jsonValuesEqual((a as Record<string, unknown>)[key], (b as Record<string, unknown>)[key])) return false;
  }
  return true;
}

/**
 * The single admission authority for a parsed `scryfall-data.json` payload,
 * used by `loadScryfallData` and by the owner art reader. Returns null when the
 * payload is not a valid map. Otherwise it points every key whose entry equals
 * the entry at that entry's own Oracle-id key at that one object, in place, and
 * returns the payload itself.
 *
 * The generator emits one entry under up to three keys (Oracle id, card name,
 * front-face name), and `JSON.parse` makes a separate copy for each; sharing
 * them roughly halves the resident map. Entries are read-only after admission,
 * so no lookup can tell a shared entry from a copy.
 */
function admitScryfallDataMap(value: unknown): ScryfallDataMap | null {
  if (!isScryfallDataMap(value)) return null;
  for (const key of Object.keys(value)) {
    const entry = value[key];
    const oracleKey = entry.oracle_id.toLowerCase();
    if (oracleKey === key || !Object.hasOwn(value, oracleKey)) continue;
    const canonical = value[oracleKey];
    if (canonical !== entry && jsonValuesEqual(canonical, entry)) value[key] = canonical;
  }
  return value;
}

function isPrintingEntry(value: unknown): value is PrintingEntry {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const entry = value as Partial<PrintingEntry>;
  return typeof entry.id === "string"
    && typeof entry.set === "string"
    && typeof entry.set_name === "string"
    && typeof entry.collector_number === "string"
    && typeof entry.released_at === "string"
    && typeof entry.border_color === "string"
    && (entry.frame == null || typeof entry.frame === "string")
    && isStringArray(entry.frame_effects)
    && typeof entry.full_art === "boolean"
    && Array.isArray(entry.faces)
    && entry.faces.length > 0
    && entry.faces.every(isScryfallImageFace);
}

/** One oracle's printings list, as the full catalog and every shard store it. */
function isPrintingsList(value: unknown): value is PrintingEntry[] {
  return Array.isArray(value) && value.length > 0 && value.every(isPrintingEntry);
}

function isPrintingsDataMap(value: unknown): value is PrintingsDataMap {
  return isNonEmptyRecord(value) && Object.values(value).every(isPrintingsList);
}

export function loadScryfallData(): Promise<ScryfallDataMap | null> {
  if (!scryfallDataPromise) {
    const pending = (async () => {
      const response = await fetch(__SCRYFALL_DATA_URL__);
      if (!response.ok) return null;
      const data = admitScryfallDataMap(await response.json());
      if (!data) return null;
      const foldedNameIndex = buildFoldedNameIndex(data);
      scryfallDataResolved = data;
      scryfallFoldedNameIndex = foldedNameIndex;
      notifyOwnerArtReadiness();
      return data;
    })()
      .catch(() => null);
    scryfallDataPromise = pending;
    void pending.then((data) => {
      if (!data && scryfallDataPromise === pending) scryfallDataPromise = null;
    });
  }
  return scryfallDataPromise;
}

let printingsDataResolved: PrintingsDataMap | null = null;

export function loadPrintingsData(): Promise<PrintingsDataMap | null> {
  if (!printingsDataPromise) {
    const pending = (async () => {
      const response = await fetch(__SCRYFALL_PRINTINGS_URL__);
      if (!response.ok) return null;
      const data: unknown = await response.json();
      if (!isPrintingsDataMap(data)) return null;
      printingsDataResolved = data;
      notifyOwnerArtReadiness();
      return data;
    })()
      .catch(() => null);
    printingsDataPromise = pending;
    void pending.then((data) => {
      if (!data && printingsDataPromise === pending) printingsDataPromise = null;
    });
  }
  return printingsDataPromise;
}

/**
 * True when both card-data maps are already in memory, so a caller that needs
 * them can run without fetching either map (pack planning may still retry a
 * shard warm-up that last failed).
 *
 * `scryfall-data.json` is 36,748,238 bytes and `scryfall-printings.json` is
 * 39,541,979 bytes, and the two loaders above memoize at module scope — so this
 * is the difference between a free read and a 76 MB download-and-parse. It
 * exists so a PASSIVE surface can decline to be what triggers that: the
 * visual-pack panel measures curated drift on mount, and a user who opens
 * Preferences without having rendered a card must not pay for a measurement
 * they never asked for.
 *
 * WHICH SESSIONS REACH THE RESIDENT STATE, precisely, because the two maps are
 * NOT loaded together and the conjunction is much narrower than "has drawn a
 * card":
 *
 *  - `scryfall-data.json` is the common one. `fetchCardImageAsset` and
 *    `fetchCardImageAssetByOracleId` each await `loadScryfallData` and nothing
 *    else, so any rendered card image has it.
 *  - `scryfall-printings.json` is loaded only by callers of `loadPrintingsData`:
 *    the visual-pack membership planners (`planCuratedPack`, `planMembership`).
 *    Per-card printing decisions never make it resident: they read one oracle's
 *    list through `getCardPrintings`, which is that oracle's shard unless a
 *    planner has made the catalog resident. Owner-art admission reads the same
 *    resident data, and otherwise a private copy of the oracle's list from its
 *    shard, which never becomes resident.
 *
 * So a user who has not selected a visual pack can play a whole game, with any
 * art preferences, and still have the printings map unloaded — and this stays
 * false for the life of the tab. For them the drift badge does not appear on
 * mount, and becomes available only when something else loads printings or
 * when they select the curated option, which plans a membership and loads
 * both.
 *
 * The conjunction is still the right test and must NOT be widened:
 * `planCuratedPack` needs both maps, so either one missing means measuring
 * would fetch. Pack planning also awaits `warmPrintingsShards`, which the
 * first plan in a tab starts; a measurement in a tab where that warm-up last
 * failed transiently retries it, and one where the family is not served does
 * not (the answer is kept for the tab). The conjunction's failure direction is
 * the safe one — it declines to measure rather than declining to protect.
 *
 * Same shape as `isLocaleArtReady`: a synchronous predicate over this module's
 * own resolved state, doubling as the caller's "do I need to load?" gate.
 */
export function isCardDataResident(): boolean {
  return scryfallDataResolved !== null && printingsDataResolved !== null;
}

function loadTokenImagesData(): Promise<TokenImagesDataMap | null> {
  if (!tokenImagesDataPromise) {
    tokenImagesDataPromise = fetch(__SCRYFALL_TOKEN_IMAGES_URL__)
      .then((r) => r.json() as Promise<TokenImagesDataMap>)
      .catch(() => null);
  }
  return tokenImagesDataPromise;
}

/**
 * Per-locale card art, partitioned by oracle: `scryfall-images.v2.<lng>.shard-<prefix>.json`
 * (`localeArtShardUrl`), projected by `scripts/lib/localized-image-shards.py` from the map
 * `scripts/gen-scryfall-locale-images.sh` builds by joining MTGJSON `foreignData` to
 * Scryfall's all-cards bulk export. A shard maps each oracle id whose shard key it is to that
 * oracle's art: English Scryfall printing id → the same printing's exact localized face URLs.
 *
 * One locale is resident at a time (the UI renders in exactly one language), and within it
 * only the oracles requested so far.
 */
interface LocalizedArtEntry {
  id: string;
  faces: Array<{ small?: string; normal?: string; art_crop?: string }>;
}

function isLocalizedArtEntry(value: unknown): value is LocalizedArtEntry {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const entry = value as Partial<LocalizedArtEntry>;
  return typeof entry.id === "string"
    && Array.isArray(entry.faces)
    && entry.faces.length > 0
    && entry.faces.every((face) =>
      Boolean(face)
      && typeof face.small === "string"
      && typeof face.normal === "string"
      && typeof face.art_crop === "string"
    );
}

/** One oracle's localized art: English printing id → localized entry. */
type OracleLocaleArt = Readonly<Record<string, LocalizedArtEntry>>;

/** One locale shard: oracle id → that oracle's art. */
type LocaleArtShard = Readonly<Record<string, OracleLocaleArt>>;

/** The art of an oracle its loaded shard lacks. Shared, so its identity is stable. */
const NO_LOCALE_ART: OracleLocaleArt = Object.freeze({});

function isOracleLocaleArt(value: unknown): value is OracleLocaleArt {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    && Object.values(value).every(isLocalizedArtEntry);
}

/** The locale shard key of an oracle id: `oracleShardKey` at the locale family's width. */
function localeArtShardKey(oracleId: string): string | null {
  return oracleShardKey(oracleId, localeArtShardPrefixWidth());
}

/** A valid locale shard: every key is an oracle id of this shard, and every value is that oracle's art. */
function isLocaleArtShard(value: unknown, shardKey: string): value is LocaleArtShard {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    && Object.entries(value).every(([oracleId, art]) =>
      localeArtShardKey(oracleId) === shardKey && isOracleLocaleArt(art));
}

/**
 * The resident locale. Its identity is the language latch: a read that finishes after a newer
 * request replaced it is discarded, even for the same language. English is `null`.
 */
interface LocaleArtResidency {
  readonly lang: string;
  /** Lowercase oracle id → its art (`NO_LOCALE_ART` when its loaded shard lacks it). */
  readonly oracles: Map<string, OracleLocaleArt>;
}

let localeArtResolved: LocaleArtResidency | null = null;
const localeArtShardLoads = new Map<string, ShardLoad<LocaleArtShard>>();
/** Shard URLs the server answered with a status a retry will not change, kept for the tab. */
const localeArtNotServed = new Set<string>();

/**
 * `lang`'s shard that would hold `oracleId`'s art: its key and URL. `null` when no shard
 * can: `lang` has no art family (`localeArtShards`), or no shard can hold the id.
 */
function localeArtShardOf(lang: string, oracleId: string): { shardKey: string; url: string } | null {
  const family = localeArtShards(lang);
  const shardKey = localeArtShardKey(oracleId);
  return family === null || shardKey === null ? null : { shardKey, url: shardUrl(family, shardKey) };
}

/**
 * What this tab knows of `lang`'s art for `oracleId`:
 * - `null`: nothing to localize. `lang` has no art family (English, or a UI language whose
 *   art is not published), no shard can hold the id, or the server does not serve its shard.
 * - the oracle's art, when `lang` is resident and the oracle has been read.
 * - `undefined`: not known yet.
 */
function residentLocaleArt(lang: string, oracleId: string): OracleLocaleArt | null | undefined {
  const id = oracleId.toLowerCase();
  const shard = localeArtShardOf(lang, id);
  if (shard === null || localeArtNotServed.has(shard.url)) return null;
  return localeArtResolved?.lang === lang ? localeArtResolved.oracles.get(id) : undefined;
}

/** The resident locale's art for `oracleId`, for synchronous funnels; `null` when there is none to apply. */
function canonicalLocaleArt(oracleId: string | null | undefined): OracleLocaleArt | null {
  if (!oracleId || localeArtResolved === null) return null;
  return residentLocaleArt(localeArtResolved.lang, oracleId) ?? null;
}

/**
 * True when `localizeImageUrl` already resolves `oracleId` in `lang`: `lang` is the resident
 * locale and this tab knows the oracle's art there (`residentLocaleArt`), either because it was
 * read or because there is nothing to read (no shard can hold the id, or the server does not
 * serve its shard). A language without an art family (`localeArtShards`: English, or a
 * UI language whose art is not published) is ready only when *no* locale is resident, because
 * its art is defined by the absence of one. Reporting it ready unconditionally would let a
 * de → en (or de → pl) switch skip the load that drops the German art, leaving German art
 * under that language's key.
 *
 * This doubles as the caller's "do I need to load?" gate, so the two meanings
 * must not diverge.
 */
export function isLocaleArtReady(lang: string, oracleId: string): boolean {
  if (localeArtShards(lang) === null) return localeArtResolved === null;
  return localeArtResolved?.lang === lang && residentLocaleArt(lang, oracleId) !== undefined;
}

/**
 * Make `lang` the resident locale and read `oracleId`'s art from its shard.
 *
 * - The language switches synchronously, before the read, so the latest request wins (de → fr
 *   → de resolving out of order cannot install a superseded language). A language without an
 *   art family (`localeArtShards`: English, or a UI language whose art is not published, such
 *   as `pl`) drops the resident locale and reads nothing.
 * - Single-flight per shard with every other request of the shard (`readShard`), in a slot of
 *   the shared parsed-shard pool. Only the requested oracle's art is retained.
 * - A shard the server does not serve is remembered for the tab, so its oracles keep English
 *   art without asking again. A failed read retains nothing, so a later request asks again.
 *   Localized art is best-effort display data, never a hard dependency.
 * - After a read that installs, warms the language's shard family for offline use
 *   (`warmLocaleArtShards`). A successful read is the evidence that the data host serves the
 *   language, so an outage starts no warm.
 * - Calling it again for a pair whose read is in flight is how a caller moves the latch back
 *   (de → fr → de): the call joins the shared read, and the oracle is installed, announced
 *   and warmed once per resident locale, however many callers share the read.
 */
export async function loadLocaleArt(lang: string, oracleId: string): Promise<void> {
  if (localeArtShards(lang) === null) {
    if (localeArtResolved !== null) {
      localeArtResolved = null;
      notifyOwnerArtReadiness();
    }
    return;
  }
  if (localeArtResolved?.lang !== lang) {
    localeArtResolved = { lang, oracles: new Map() };
    notifyOwnerArtReadiness();
  }
  const residency = localeArtResolved;
  const id = oracleId.toLowerCase();
  const shard = localeArtShardOf(lang, id);
  if (shard === null) return;
  const { shardKey, url } = shard;
  if (localeArtNotServed.has(url) || residency.oracles.has(id)) return;
  const read = await readShard(localeArtShardLoads, url,
    (value): value is LocaleArtShard => isLocaleArtShard(value, shardKey));
  switch (read.kind) {
    case "skipped":
    case "failed":
      return;
    case "not-served":
      if (localeArtNotServed.has(url)) return;
      localeArtNotServed.add(url);
      notifyOwnerArtReadiness();
      return;
    case "loaded":
      if (localeArtResolved !== residency || residency.oracles.has(id)) return;
      residency.oracles.set(id, Object.hasOwn(read.shard, id) ? read.shard[id] : NO_LOCALE_ART);
      notifyOwnerArtReadiness();
      void warmLocaleArtShards(lang);
      return;
  }
}

/**
 * The resident locale's art for `oracleId`, once its shard read has settled, for async funnels
 * (a first-resolved URL is already localized). No resident locale (a language without an art
 * family, English included), or no oracle, resolves `null` at once.
 */
async function settledLocaleArt(oracleId: string | null | undefined): Promise<OracleLocaleArt | null> {
  const residency = localeArtResolved;
  if (residency === null || !oracleId) return null;
  await loadLocaleArt(residency.lang, oracleId);
  return canonicalLocaleArt(oracleId);
}

/** The printings a viewer may select: every printing except The List (`plst`) reprints. */
function selectablePrintings(printings: readonly PrintingEntry[]): PrintingEntry[] {
  return printings.filter((printing) => printing.set !== "plst");
}

/**
 * The oracle's printings list already in memory, without loading anything: the
 * full catalog's list when an intentional whole-catalog consumer has made it
 * resident (`[]` when the catalog lacks the oracle), otherwise the list the
 * per-oracle loader retains, otherwise `undefined`.
 */
function residentOraclePrintings(oracleId: string): PrintingEntry[] | undefined {
  if (printingsDataResolved) {
    return Object.hasOwn(printingsDataResolved, oracleId) ? printingsDataResolved[oracleId] : [];
  }
  return oraclePrintingsResolved.get(oracleId);
}

/**
 * Whether the oracle has more than one selectable printing, answered from the
 * list already in memory (see `residentOraclePrintings`); never loads. False
 * until that list is resident. A caller that needs the answer awaits
 * `getCardPrintings(oracleId)` first: once it settles the list is resident,
 * unless the shard read failed or no shard can hold the id, which leave the
 * answer false.
 */
export function hasAlternatePrintingsSync(oracleId: string): boolean {
  return selectablePrintings(residentOraclePrintings(oracleId) ?? []).length > 1;
}

/**
 * One oracle's selectable printings when the answer is definitive: `[]` means
 * a loaded catalog or shard lacks this oracle. Resolves `null` when the read
 * did not settle the answer (the shard failed, was not served, or the read was
 * skipped), which a negative cache must not record as "no printings".
 */
export async function getCardPrintingsIfKnown(oracleId: string): Promise<PrintingEntry[] | null> {
  if (!printingsDataResolved && printingsDataPromise) await printingsDataPromise;
  const resident = residentOraclePrintings(oracleId);
  if (resident !== undefined) return selectablePrintings(resident);
  const read = await readOraclePrintings(oracleId);
  return read.kind === "loaded" ? selectablePrintings(read.printings) : null;
}

/**
 * One oracle's selectable printings: the single per-oracle authority for every
 * per-card printing decision. Reads the resident list (see
 * `residentOraclePrintings`) and otherwise loads only the oracle's printings
 * shard (`loadOraclePrintings`); never starts a full-catalog load. A
 * full-catalog load an intentional consumer has already started is awaited
 * first, so a read during it gets the catalog's list without a shard fetch;
 * if that load fails, the shard is read. Collapses an unavailable read to `[]`;
 * callers that cache emptiness use `getCardPrintingsIfKnown`.
 */
export async function getCardPrintings(oracleId: string): Promise<PrintingEntry[]> {
  return (await getCardPrintingsIfKnown(oracleId)) ?? [];
}

/** A per-oracle shard family: its URL template (`{prefix}` still to fill with a shard key) and its prefix width. */
interface ShardFamily {
  template: string;
  width: number;
}

function shardUrl(family: ShardFamily, shardKey: string): string {
  return family.template.replace("{prefix}", shardKey);
}

function printingsShards(): ShardFamily {
  return { template: __SCRYFALL_PRINTINGS_SHARD_URL_TEMPLATE__, width: printingsShardPrefixWidth() };
}

/**
 * `lang`'s card-art shard family, or `null` when the build declares none for it: only the
 * locales data-files.json lists shards for have one (`__SCRYFALL_IMAGES_LOCALE_SHARD_LOCALES__`).
 * Every other language has no localized art. That includes English, whose art is the absence
 * of locale art, and a UI language whose art is not published (`pl`). Nothing is read for
 * such a language, so a host that answers an unknown path with its index page is never asked.
 */
function localeArtShards(lang: string): ShardFamily | null {
  return __SCRYFALL_IMAGES_LOCALE_SHARD_LOCALES__.includes(lang)
    ? { template: __SCRYFALL_IMAGES_LOCALE_SHARD_URL_TEMPLATE__.replace("{lng}", lang), width: localeArtShardPrefixWidth() }
    : null;
}

/** URL of the printings shard named by `shardKey` (see `printingsShardKey`). */
export function printingsShardUrl(shardKey: string): string {
  return shardUrl(printingsShards(), shardKey);
}

/** URL of `lang`'s card-art shard named by `shardKey`: the per-oracle partition of that locale's art (`scryfall-images.v2.<lng>.shard-<prefix>.json`); `null` when `lang` has no art family (`localeArtShards`). */
export function localeArtShardUrl(lang: string, shardKey: string): string | null {
  const family = localeArtShards(lang);
  return family === null ? null : shardUrl(family, shardKey);
}

type PrintingsShard = Record<string, PrintingEntry[]>;

/**
 * The fixed bound on parsed shards held at once (shard reads in flight), across
 * every shard family. One slot pool (`parsedShardSlots`) serves the shared
 * shard reader (`readShard`) and the owner-art reader's private shard reads,
 * so together they read and parse at most this many shards at once. At prefix
 * width 1 the largest printings shard peaks at about 12 MB while it parses.
 */
const PARSED_SHARD_LIMIT = 2;

/** A fixed number of concurrent shard reads; a waiter takes the next free slot, first come first served. */
interface ShardSlots {
  acquire(): Promise<void>;
  release(): void;
}

function shardSlots(limit: number): ShardSlots {
  let running = 0;
  const queue: Array<() => void> = [];
  return {
    acquire() {
      if (running < limit) {
        running += 1;
        return Promise.resolve();
      }
      return new Promise((resolve) => queue.push(resolve));
    },
    release() {
      const next = queue.shift();
      if (next) next();
      else running -= 1;
    },
  };
}

const oraclePrintingsResolved = new Map<string, PrintingEntry[]>();
const printingsShardLoads = new Map<string, ShardLoad<PrintingsShard>>();
const parsedShardSlots = shardSlots(PARSED_SHARD_LIMIT);

/** A shard: an object (empty allowed) whose every key belongs to `shardKey`. */
function isPrintingsShard(value: unknown, shardKey: string): value is PrintingsShard {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    && Object.entries(value).every(([oracleId, printings]) =>
      printingsShardKey(oracleId) === shardKey && isPrintingsList(printings));
}

/**
 * How a shard read ended.
 * - `loaded`: the server answered ok and the body is a valid shard.
 * - `not-served`: the server answered a status a retry will not change
 *   (`shardStatusOutcome`).
 * - `failed`: the fetch rejected, the body did not parse or is not a valid
 *   shard, or the status is transient. Whether the shard is served is unknown.
 */
type ShardRead<S> = { kind: "loaded"; shard: S } | { kind: "not-served" | "failed" | "skipped" };
interface ShardLoad<S> {
  pending: Promise<ShardRead<S>>;
  guards: Array<() => boolean> | null;
}

/** The one status classification of a non-ok shard answer, for reads and warm-ups alike. */
function shardStatusOutcome(status: number): "not-served" | "failed" {
  return status === 408 || status === 429 || status >= 500 ? "failed" : "not-served";
}

/**
 * Reads and parses one shard of a family in a slot of `parsedShardSlots`.
 * Single-flight per URL: concurrent callers share one read through the
 * family's `loads`. The entry is dropped on settle, which releases the parsed
 * shard once its waiting callers have read it and lets the next request read
 * again; whether to remember an outcome is the caller's decision.
 */
function readShard<S>(
  loads: Map<string, ShardLoad<S>>,
  url: string,
  admit: (value: unknown) => value is S,
  canStart?: () => boolean,
): Promise<ShardRead<S>> {
  const loading = loads.get(url);
  if (loading) {
    if (canStart) loading.guards?.push(canStart);
    else loading.guards = null;
    return loading.pending;
  }
  const read = async (): Promise<ShardRead<S>> => {
    await parsedShardSlots.acquire();
    try {
      const guards = load.guards;
      if (guards && !guards.some((allowed) => allowed())) {
        // Evict before publishing "skipped": an ordinary lookup must start a real read.
        loads.delete(url);
        return { kind: "skipped" };
      }
      const response = await fetch(url);
      if (!response.ok) return { kind: shardStatusOutcome(response.status) };
      const data: unknown = await response.json();
      return admit(data) ? { kind: "loaded", shard: data } : { kind: "failed" };
    } finally {
      parsedShardSlots.release();
    }
  };
  const load: ShardLoad<S> = { pending: read().catch(() => ({ kind: "failed" as const })), guards: canStart ? [canStart] : null };
  loads.set(url, load);
  void load.pending.then(() => {
    if (loads.get(url) === load) loads.delete(url);
  });
  return load.pending;
}

/**
 * One oracle's printings list, read from its per-oracle printings shard.
 *
 * - Returns the list as the shard stores it: the full catalog's list,
 *   unfiltered (`getCardPrintings` applies the `plst` rule).
 * - Never fetches or reads the full catalog.
 * - Retains every requested oracle's list, `[]` for an oracle its loaded shard
 *   lacks, so residency is bounded by the oracles requested plus
 *   `PARSED_SHARD_LIMIT` shards.
 * - Yields `[]` and retains nothing when the shard is not served, failed or
 *   invalid, so a later request asks again, as `loadPrintingsData` does.
 */
export async function loadOraclePrintings(oracleId: string): Promise<PrintingEntry[]> {
  const read = await readOraclePrintings(oracleId);
  return read.kind === "loaded" ? read.printings : [];
}

type OraclePrintingsRead =
  | { kind: "loaded"; printings: PrintingEntry[] }
  | { kind: "attempted" }
  | { kind: "skipped" };

/**
 * Reads one oracle's printings list, distinguishing a loaded list (even an
 * empty one for an oracle the shard lacks) from a read that produced no
 * definitive answer: `skipped` made no request, `attempted` asked but the shard
 * was not served, failed or was invalid.
 */
async function readOraclePrintings(oracleId: string, canStart?: () => boolean): Promise<OraclePrintingsRead> {
  const retained = oraclePrintingsResolved.get(oracleId);
  if (retained !== undefined) return { kind: "loaded", printings: retained };
  const shardKey = printingsShardKey(oracleId);
  if (shardKey === null) return { kind: "skipped" };
  const read = await readShard(printingsShardLoads, printingsShardUrl(shardKey),
    (value): value is PrintingsShard => isPrintingsShard(value, shardKey), canStart);
  switch (read.kind) {
    case "skipped":
      return { kind: "skipped" };
    case "not-served":
    case "failed":
      return { kind: "attempted" };
    case "loaded": {
      const printings = Object.hasOwn(read.shard, oracleId) ? read.shard[oracleId] : [];
      oraclePrintingsResolved.set(oracleId, printings);
      // Owner-art readers prefer a retained list to their private copy.
      notifyOwnerArtReadiness();
      return { kind: "loaded", printings };
    }
  }
}

/**
 * How a shard-family warm-up ended, for one shard or for the whole family.
 * - `"warmed"`: every shard answered ok and its body was read to the end.
 * - `"not-served"`: no shard failed transiently, and at least one answered a
 *   status a retry will not change (404, 410, any other 4xx but 408 and 429).
 *   The server does not serve it; online reads find nothing for its oracles either.
 * - `"failed"`: a fetch rejected, a body read threw, or the answer was 5xx,
 *   408 or 429. Whether the shard is served is unknown, so retry.
 */
export type ShardWarmOutcome = "warmed" | "not-served" | "failed";

/** Which outcome a family reports when its shards disagree: a transient
 *  failure over a shard the server does not serve over a shard that arrived. */
const WARM_OUTCOME_SEVERITY = { warmed: 0, "not-served": 1, failed: 2 } as const satisfies Record<ShardWarmOutcome, number>;

/** Fetches one shard and reads its body to the end, discarding each chunk. */
async function warmShard(url: string): Promise<ShardWarmOutcome> {
  try {
    const response = await fetch(url);
    if (!response.ok) return shardStatusOutcome(response.status);
    const reader = response.body?.getReader();
    if (reader) while (!(await reader.read()).done) { /* discard */ }
    return "warmed";
  } catch {
    return "failed";
  }
}

/** Each family's warm-up in this tab, keyed by the family's template. */
const shardFamilyWarms = new Map<string, Promise<ShardWarmOutcome>>();

/**
 * Fetches every shard of `family` in full so the service worker's runtime
 * cache for the family holds all of them, for sessions that later run
 * offline. Nothing is parsed, retained or slot-bounded: each body is drained
 * chunk by chunk, and the service worker stores its own copy of the
 * response, so draining only makes this settle after every byte has arrived.
 *
 * Single-flight per family per tab. `"warmed"` and `"not-served"` are kept
 * for the tab (a data host that later gains the family is warmed after a
 * reload); a `"failed"` attempt is dropped so the next call retries that
 * family. The family's outcome is its worst shard's.
 */
function warmShardFamily(family: ShardFamily): Promise<ShardWarmOutcome> {
  const warming = shardFamilyWarms.get(family.template);
  if (warming) return warming;
  const pending = Promise.all(shardFamilyPrefixes(family.width).map((prefix) => warmShard(shardUrl(family, prefix))))
    .then((outcomes) => outcomes.reduce<ShardWarmOutcome>(
      (worst, outcome) => (WARM_OUTCOME_SEVERITY[outcome] > WARM_OUTCOME_SEVERITY[worst] ? outcome : worst),
      "warmed",
    ));
  shardFamilyWarms.set(family.template, pending);
  void pending.then((outcome) => {
    if (outcome === "failed" && shardFamilyWarms.get(family.template) === pending) shardFamilyWarms.delete(family.template);
  });
  return pending;
}

/**
 * Warms the printings shard family (`warmShardFamily`). Offline,
 * `getCardPrintings` can read only shards that cache holds. Pack planning
 * calls this beside `loadPrintingsData`, because planning is where the full
 * catalog used to reach the cache for a user with installed art. Where the
 * server does not serve a shard, online reads `[]` for its oracles too, so
 * `"not-served"` is not a planning failure; only `"failed"` is.
 */
export function warmPrintingsShards(): Promise<ShardWarmOutcome> {
  return warmShardFamily(printingsShards());
}

/**
 * Warms `lang`'s card-art shard family (`warmShardFamily`), so its localized
 * art is available offline. A language without an art family (`localeArtShards`:
 * English, or a UI language whose art is not published) answers `"not-served"`
 * and fetches nothing.
 */
export function warmLocaleArtShards(lang: string): Promise<ShardWarmOutcome> {
  const family = localeArtShards(lang);
  return family === null ? Promise.resolve("not-served") : warmShardFamily(family);
}

let singletonPrintingsPromise: Promise<Record<string, unknown> | null> | undefined;
let singletonPrintingsResolved: Record<string, unknown> | null = null;

function singletonPrinting(catalog: Record<string, unknown> | null, oracleId: string) {
  const entry = catalog?.[oracleId.toLowerCase()];
  return isPrintingEntry(entry) && isStringArray(entry.games) && isStringArray(entry.finishes)
    && (entry.promo_types === undefined || isStringArray(entry.promo_types)) ? entry : undefined;
}

async function loadSingletonPrintings() {
  if (!singletonPrintingsPromise) {
    singletonPrintingsPromise = (async () => {
      const response = await fetch(__SCRYFALL_PRINTINGS_SINGLETONS_URL__);
      if (!response.ok) return null;
      const data: unknown = await response.json();
      return isNonEmptyRecord(data) ? data : null;
    })().catch(() => null).then((catalog) => {
      singletonPrintingsResolved = catalog;
      if (catalog) notifyOwnerArtReadiness();
      else singletonPrintingsPromise = undefined;
      return catalog;
    });
  }
  return singletonPrintingsPromise;
}

/** Undefined means there is no resident oracle entry to rule out a speculative read. */
function residentNormalLayout(oracleId: string): boolean | undefined {
  const entry = scryfallDataResolved?.[oracleId];
  return entry === undefined ? undefined : entry.layout === "normal";
}

type PrintingWarmOutcome = "attempted" | "skipped";

/** Recheck the shown front before each fetch. A failed fetch still counts as an attempt. */
export function warmCardPrintingMetadata(
  oracleId: string,
  canStart: () => boolean,
  owner?: { printing: CardPrinting; language: string },
): Promise<PrintingWarmOutcome> | undefined {
  const allowed = () => {
    if (!canStart() || residentNormalLayout(oracleId) === false) return false;
    // Owner art can be showing from private snapshots before the ordinary shard is resident.
    if (owner?.printing.set_code && owner.printing.collector_number) {
      const set = owner.printing.set_code.toLowerCase();
      const matches = (row: PrintingEntry) => row.set === set && row.collector_number === owner.printing.collector_number;
      const rows = ownerOraclePrintings(oracleId);
      let printing = rows && selectablePrintings(rows).find(matches);
      if (!printing && owner.printing.finish !== undefined) {
        const singleton = singletonPrinting(singletonPrintingsResolved ?? ownerSingletons.snapshot, oracleId);
        if (singleton && matches(singleton)) printing = singleton;
      }
      if (printing) {
        const normal = printing.faces[0]?.normal;
        return !normal || localizeImageUrl(normal, ownerOracleLocaleArt(owner.language, oracleId)) === normal;
      }
    }
    const normal = scryfallDataResolved?.[oracleId]?.faces[0]?.normal;
    return !normal || localizeImageUrl(normal, canonicalLocaleArt(oracleId)) === normal;
  };
  if (!allowed()) return;
  const resident = residentOraclePrintings(oracleId);
  if (resident?.length || (resident && singletonPrintingsResolved)) return;
  return (async (): Promise<PrintingWarmOutcome> => {
    if (!resident) {
      if (printingsDataPromise) await printingsDataPromise;
      if (!allowed()) return "skipped";
      if (!residentOraclePrintings(oracleId)) {
        const read = await readOraclePrintings(oracleId, allowed);
        if (read.kind === "skipped") return "skipped";
      }
    }
    if (residentOraclePrintings(oracleId)?.length === 0) {
      if (!allowed()) return "skipped";
      await loadSingletonPrintings();
    }
    return "attempted";
  })();
}

/** Exact English assets for an already-resident, ordinary single-faced printing. Never loads. */
export function residentNormalPrinting(oracleId: string, normal: string): PrintingEntry | undefined {
  if (!residentNormalLayout(oracleId)) return;
  const printing = residentOraclePrintings(oracleId)?.find((entry) => entry.faces[0]?.normal === normal)
    ?? singletonPrinting(singletonPrintingsResolved, oracleId);
  return printing?.faces.length === 1 && printing.faces[0]?.normal === normal ? printing : undefined;
}

/** Finish metadata for the image rendered when the stored art selector falls through. */
export async function getCanonicalFinishPrinting(oracleId: string, printings: PrintingEntry[]) {
  const entry = (await loadScryfallData())?.[oracleId.toLowerCase()];
  if (!entry) return undefined;
  // English on purpose: the id below must match a row of the English printings list.
  const art = await resolveImageAssetWithPrintingFallback(entry, 0, "normal", entry.name, null).catch(() => null);
  const id = art?.semantic.englishPrintingId ?? imagePrintingId(splitSizedImageUrl(art?.src));
  if (!id) return undefined;
  const match = findPrintingById(printings, id);
  if (match) return match;
  const singleton = singletonPrinting(await loadSingletonPrintings(), oracleId);
  return singleton?.id === id ? singleton : undefined;
}

export async function getCardPrintingsByName(cardName: string): Promise<PrintingEntry[]> {
  await loadScryfallData();
  const entry = lookupEntryByName(cardName);
  if (!entry) return [];
  return getCardPrintings(entry.oracle_id);
}

/** A printing face's image URL in `art`'s language (English when `art` is null); null for no image or Scryfall's placeholder. */
function printingImageUrl(
  printing: PrintingEntry,
  faceIndex: number,
  size: ImageSize,
  art: OracleLocaleArt | null,
): string | null {
  const face = printing.faces[faceIndex] ?? printing.faces[0];
  const url = localFaceImageUrl(face, size, art) ?? null;
  return url && !isPlaceholderImageUrl(url) ? url : null;
}

/**
 * A printing face's image URL, localized with `oracleId`'s resident art. Synchronous: an
 * oracle whose shard has not arrived resolves English until its art-cache event re-renders
 * the caller.
 */
export function resolvePrintingImageUrl(
  printing: PrintingEntry,
  faceIndex: number,
  size: ImageSize,
  oracleId: string,
): string | null {
  return printingImageUrl(printing, faceIndex, size, canonicalLocaleArt(oracleId));
}

export function findPrintingById(
  printings: PrintingEntry[],
  scryfallId: string,
): PrintingEntry | undefined {
  return printings.find((p) => p.id === scryfallId);
}

/** Pick the earliest printing by release date, breaking ties by collector number. */
export function pickOldestPrinting(printings: PrintingEntry[]): PrintingEntry {
  return [...printings].sort((a, b) => {
    const byDate = a.released_at.localeCompare(b.released_at);
    if (byDate !== 0) return byDate;
    return a.collector_number.localeCompare(b.collector_number, undefined, {
      numeric: true,
    });
  })[0];
}

export function resolveOracleIdSync(cardName: string): string | null {
  if (!scryfallDataResolved) return null;
  return lookupEntryByName(cardName)?.oracle_id ?? null;
}

export interface AlternateCardFace {
  name: string;
  faceIndex: number;
  side: "front" | "back";
}

const PHYSICAL_MULTI_FACE_LAYOUTS = new Set([
  "transform",
  "modal_dfc",
  "meld",
  "double_faced_token",
  "reversible_card",
]);

export function resolveAlternateCardFaceSync(
  cardName: string,
): AlternateCardFace | null | undefined {
  if (!scryfallDataResolved) return undefined;
  const entry = lookupEntryByName(cardName);
  if (!entry) return undefined;
  if (entry.faces.length < 2 || !entry.layout || !PHYSICAL_MULTI_FACE_LAYOUTS.has(entry.layout)) {
    return null;
  }

  const normalizedName = normalizeCardName(cardName).toLowerCase();
  const currentFaceIndex = entry.face_names.indexOf(normalizedName);
  const activeFaceIndex = currentFaceIndex >= 0 ? currentFaceIndex : 0;
  const alternateFaceIndex = activeFaceIndex === 0 ? 1 : 0;
  const displayFaceNames = entry.name.split(" // ");
  return {
    name: displayFaceNames[alternateFaceIndex] ?? entry.face_names[alternateFaceIndex],
    faceIndex: alternateFaceIndex,
    side: alternateFaceIndex === 0 ? "front" : "back",
  };
}

/**
 * Resolve the numeric Scryfall face index for an engine-reported `faceName`.
 *
 * The printings/art-strategy path (`resolvePrintingImageUrl`) keys off a raw
 * numeric `faceIndex`, but for a DFC/MDFC the engine only knows the *active
 * face's name* — and for an MDFC cast as its back face, `transformed` stays
 * `false`, so `cardImageLookup` yields `faceIndex: 0` (the front). This helper
 * recovers the correct index by matching `faceName` against the entry's
 * `face_names` array, the same way the canonical oracle-id image path does.
 * Returns `null` when the data isn't loaded yet or the face can't be matched,
 * so callers fall back to their provided `faceIndex`.
 */
export function resolveFaceIndexSync(
  oracleId: string,
  faceName: string | undefined,
): number | null {
  if (!scryfallDataResolved || !faceName) return null;
  const entry = scryfallDataResolved[oracleId.toLowerCase()];
  if (!entry) return null;
  const idx = entry.face_names.indexOf(faceName.toLowerCase());
  return idx >= 0 ? idx : null;
}

export function isCardImageRotatedSync(
  oracleId: string,
  cardName: string,
  faceIndex = 0,
): boolean {
  if (!scryfallDataResolved) return false;
  const entry = scryfallDataResolved[oracleId.toLowerCase()]
    ?? lookupEntryByName(cardName);
  return entry ? isSidewaysFace(entry, faceIndex) : false;
}

/** Kamigawa-style flip cards (Scryfall `layout: "flip"`) print both halves in a
 * single image, the alternate half rotated 180°. The preview lets the user spin
 * the image to read that half; this reports whether a card is that layout. */
export function isCardImageFlipLayoutSync(oracleId: string, cardName: string): boolean {
  if (!scryfallDataResolved) return false;
  const entry = scryfallDataResolved[oracleId.toLowerCase()]
    ?? lookupEntryByName(cardName);
  return isFlipLayout(entry?.layout);
}

const SCRYFALL_DELAY_MS = 100;
const MAX_RETRIES = 3;
const BASE_BACKOFF_MS = 1000;

const IMAGE_SIZES = ["small", "normal", "large", "art_crop"] as const;

export type ImageSize = (typeof IMAGE_SIZES)[number];

/**
 * Intrinsic pixel width of each Scryfall image variant, measured from the JPEG
 * SOF markers of the assets themselves. Only the two rungs the `srcset` ladder
 * offers are listed — see `deriveImageUrl` for why `large` is not one of them.
 */
export const IMAGE_SIZE_WIDTHS: Record<"small" | "normal", number> = {
  small: 146,
  normal: 488,
};

/**
 * A Scryfall CDN image URL carries exactly five path segments, the first of
 * which is the size variant:
 *
 *   `https://cards.scryfall.io/normal/front/w/r/war-room.jpg?1783905318`
 *                              └─ 1 ──┘└─ 2 ┘└3┘└4┘└──── 5 ────┘
 *
 * Splitting (rather than `new URL()`) is deliberate: this runs on every image
 * the client renders, including `""` for face-down cards and bare filenames
 * from test mocks, and `new URL()` *throws* on both. `URL.parse()` returns null
 * instead of throwing but is Chrome 126+/Safari 18+ only — narrower than the
 * browsers this ladder's `200px` fallback exists to serve. String splitting
 * has no failure mode: unrecognized input simply isn't size-derivable.
 *
 * Returns null for anything that is not a five-segment sized URL, which
 * correctly excludes `CARD_BACK_URL` (four segments) and the
 * `errors.scryfall.com/soon.jpg` placeholder (one) — the latter must stay
 * byte-identical or `isPlaceholderImageUrl`'s `===` stops gating the
 * printing-fallback chain.
 */
function splitSizedImageUrl(
  url: string | null | undefined,
): { scheme: string; segments: string[]; size: ImageSize } | null {
  if (!url) return null;
  const [scheme, rest, ...extra] = url.split("://");
  if (rest === undefined || extra.length > 0) return null;
  // `segments[0]` is the host; the five path segments follow it.
  const segments = rest.split("/");
  if (segments.length !== 6) return null;
  const size = segments[1];
  if (!IMAGE_SIZES.includes(size as ImageSize)) return null;
  return { scheme, segments, size: size as ImageSize };
}

/** The size variant a Scryfall image URL serves, or null if it isn't one. */
export function imageUrlSize(url: string | null | undefined): ImageSize | null {
  return splitSizedImageUrl(url)?.size ?? null;
}

/**
 * Rewrite a Scryfall image URL to a different size variant, returning the input
 * unchanged when it isn't a size-derivable URL. The query string rides on the
 * final path segment, so it is preserved without special handling.
 */
export function deriveImageUrl(url: string, size: ImageSize): string {
  const parsed = splitSizedImageUrl(url);
  if (!parsed) return url;
  const segments = [...parsed.segments];
  segments[1] = size;
  return `${parsed.scheme}://${segments.join("/")}`;
}

function imagePrintingId(parsed: ReturnType<typeof splitSizedImageUrl>): string | undefined {
  const filename = parsed?.segments[5];
  if (!filename) return undefined;
  const dot = filename.indexOf(".");
  return dot < 0 ? undefined : filename.slice(0, dot);
}

/**
 * Rewrite a Scryfall image URL to `art`'s printing of the same card, returning
 * the input unchanged when `art` is null, the URL is not a sized Scryfall URL,
 * or that printing has no localized sibling.
 *
 * Reusing `splitSizedImageUrl` is load-bearing, not stylistic. It rejects
 * `CARD_BACK_URL` (four path segments) and the `errors.scryfall.com/soon.jpg`
 * placeholder (one) — and the placeholder MUST come back byte-identical or
 * `isPlaceholderImageUrl`'s `===` stops gating the printing-fallback chain,
 * silently disabling art fallback for every card with missing art. A regex that
 * merely found a UUID in the path would rewrite both.
 *
 * The trailing `?<timestamp>` is dropped: it is the *English* printing's
 * cache-buster and means nothing for a different Scryfall object. Omitting it
 * costs only the ability to notice a re-scan of that art.
 */
function localizeImageUrl(
  url: string,
  art: OracleLocaleArt | null,
): string {
  if (!art) return url;
  const parsed = splitSizedImageUrl(url);
  if (!parsed) return url;
  const id = imagePrintingId(parsed);
  if (!id) return url;
  const localized = Object.hasOwn(art, id) ? art[id] : undefined;
  if (!localized) return url;
  const faceIndex = parsed.segments[2] === "back" ? 1 : 0;
  const face = localized.faces[faceIndex] ?? localized.faces[0];
  if (!face) return url;
  const localizedUrl = parsed.size === "art_crop"
    ? face.art_crop
    : parsed.size === "small"
      ? face.small
      : face.normal;
  return localizedUrl ?? url;
}

/**
 * Resolve one stored local face to a URL for the requested size.
 *
 * `scryfall-data.json` stores only `normal` and `art_crop` per face; `small` is
 * derived from the `normal` URL. `large` deliberately collapses to `normal`:
 * the 672px asset is ~+51 KB and ~+90% more decoded bitmap per card, and the
 * only `large` consumer (`AttachmentFan`) renders at 176-384 CSS px where it
 * would buy nothing — on a platform with this app's documented Safari/iOS OOM
 * history. Do not "fix" this without measuring that memory cost.
 */
function localFaceImageUrl(
  face: ScryfallImageFace | undefined,
  size: ImageSize,
  art: OracleLocaleArt | null,
): string | undefined {
  if (!face) return undefined;
  // Localization is applied here, at the single funnel every stored-URL path
  // reaches (`resolveImageUrl`, `printingImageUrl`, and the local token
  // lookup), rather than in each caller. Size derivation and localization
  // commute — `deriveImageUrl` rewrites segment 1, `localizeImageUrl` rewrites
  // segments 3-5 — so the order below is immaterial.
  if (size === "art_crop") {
    return face.art_crop ? localizeImageUrl(face.art_crop, art) : undefined;
  }
  if (size === "small") {
    const url = face.small ?? (face.normal ? deriveImageUrl(face.normal, "small") : undefined);
    return url ? localizeImageUrl(url, art) : undefined;
  }
  return face.normal ? localizeImageUrl(face.normal, art) : undefined;
}

export interface CardImageAsset {
  src: string;
  isRotated: boolean;
  source: CardImageSource;
  rungs?: ImageRungs;
  semantic: {
    oracleId?: string;
    englishPrintingId?: string;
    faceIndex: number;
    alias?: string;
  };
}

function remoteImageSource(src: string, size: ImageSize): { source: CardImageSource; rungs?: ImageRungs } {
  const rungs = size === "art_crop" || imageUrlSize(src) === null
    ? undefined
    : { small: deriveImageUrl(src, "small"), normal: deriveImageUrl(src, "normal") };
  return { source: { kind: "remote", src, rungs }, rungs };
}

/** Whether face `faceIndex` of a card is printed landscape, so its image must
 * be turned to read. The generator decides this per face: Scryfall `split`
 * layouts (split cards, Rooms) are rotated as a whole image, except Aftermath
 * cards, which share that layout but are printed portrait with only the
 * Aftermath half sideways; and a battle's front face is landscape while its
 * back face is an ordinary portrait card. The face lookup mirrors
 * `resolveImageUrl` so orientation always describes the image actually shown.
 * Data generated before `orientation` existed (served until the next
 * regenerate) falls back to the layout and keywords, which covers only split
 * layouts without Aftermath and leaves every other face upright. */
function isSidewaysFace(entry: ScryfallDataEntry, faceIndex: number): boolean {
  const orientation = (entry.faces[faceIndex] ?? entry.faces[0])?.orientation;
  if (orientation) return orientation === "landscape";
  return entry.layout === "split" && !entry.keywords.includes("Aftermath");
}

function isFlipLayout(layout: string | undefined): boolean {
  return layout === "flip";
}

export interface ScryfallCard {
  id?: string;
  oracle_id?: string;
  name: string;
  mana_cost: string;
  cmc: number;
  type_line: string;
  oracle_text?: string;
  colors?: string[];
  color_identity: string[];
  keywords?: string[];
  legalities?: Record<string, string>;
  image_uris?: Record<string, string>;
  card_faces?: Array<{
    name: string;
    image_uris?: Record<string, string>;
  }>;
}

/** The engine-published key of `format`'s legality table; undefined when the card data records none. */
export function scryfallLegalityKey(format: GameFormat): string | undefined {
  return formatMetadata(format)?.legality_key ?? undefined;
}

interface ScryfallSearchResponse {
  data: ScryfallCard[];
  total_cards: number;
  has_more: boolean;
}

let nextRequestAt = 0;

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function claimScryfallQueueSlot(): Promise<() => void> {
  const prior = scryfallQueue.catch(() => undefined);
  let release!: () => void;
  scryfallQueue = new Promise<void>((resolve) => {
    release = resolve;
  });
  await prior;
  return release;
}

function parseRetryDelayMs(retryAfter: string | null, attempt: number): number {
  if (!retryAfter) {
    return BASE_BACKOFF_MS * 2 ** attempt;
  }

  const retryAfterSeconds = Number.parseInt(retryAfter, 10);
  if (Number.isFinite(retryAfterSeconds)) {
    return retryAfterSeconds * 1000;
  }

  const retryAfterAt = Date.parse(retryAfter);
  if (Number.isFinite(retryAfterAt)) {
    return Math.max(0, retryAfterAt - Date.now());
  }

  return BASE_BACKOFF_MS * 2 ** attempt;
}

/**
 * Rate-limited fetch with 429 backoff and retry.
 *
 * Enforces a minimum delay between requests (Scryfall asks for 50-100ms),
 * and automatically retries on 429 using the Retry-After header with
 * exponential backoff as a fallback.
 *
 * On 429, the queue slot is held during the backoff sleep so that no other
 * requests can interleave and overwrite the backoff timestamp.
 */
async function rateLimitedFetch(
  url: string,
): Promise<Response> {
  let attempt = 0;

  const release = await claimScryfallQueueSlot();
  try {
    while (true) {
      const delayMs = Math.max(0, nextRequestAt - Date.now());
      if (delayMs > 0) {
        await sleep(delayMs);
      }

      try {
        const response = await fetch(url);
        if (response.status === 429) {
          const backoffMs = parseRetryDelayMs(
            response.headers.get("Retry-After"),
            attempt,
          );
          nextRequestAt = Date.now() + backoffMs;
          if (attempt >= MAX_RETRIES) {
            return response;
          }
          attempt += 1;
          continue;
        }

        nextRequestAt = Date.now() + SCRYFALL_DELAY_MS;
        return response;
      } catch (error) {
        // Network errors (including CORS-blocked 429s) — apply backoff
        // before both retries AND final throw so the next queued request
        // doesn't fire immediately into another rate limit.
        nextRequestAt = Date.now() + BASE_BACKOFF_MS * 2 ** attempt;
        if (attempt >= MAX_RETRIES) {
          throw error;
        }
        attempt += 1;
      }
    }
  } finally {
    release();
  }
}

/**
 * Strip deck-format decorators that are not part of the card's official name.
 *
 * Handles: set codes `[UZ]`, treatment tags `<retro>`, collector numbers
 * `<288>`, and foil markers `(F)`.
 *
 * Examples:
 *   "Goblin Lackey [UZ]"                      → "Goblin Lackey"
 *   "Abrade <retro>"                           → "Abrade"
 *   "Krenko, Mob Boss <retro> [RVR] (F)"       → "Krenko, Mob Boss"
 *   "Mountain <288>"                            → "Mountain"
 */
export function normalizeCardName(name: string): string {
  return name
    .replace(/\s*(?:<[^>]*>|\[[^\]]*\]|\(F\))\s*/g, " ")
    .trim();
}

/** Strip combining marks so "Eomer" matches "Éomer" in local image data. */
function foldDiacritics(value: string): string {
  return value.normalize("NFD").replace(/\p{M}/gu, "");
}

function buildFoldedNameIndex(data: ScryfallDataMap): Map<string, string> {
  const index = new Map<string, string>();
  for (const key of Object.keys(data)) {
    const folded = foldDiacritics(key);
    if (!index.has(folded)) {
      index.set(folded, key);
    }
    // Decks saved while the deck repair rewrote a bare "/" to " // " carry a
    // name like "Summon: Choco/Mog" as "Summon: Choco // Mog"; index that
    // spelling too.
    if (!key.includes("//")) {
      const parts = key.split("/").map((part) => part.trim()).filter(Boolean);
      if (parts.length > 1) {
        const spaced = foldDiacritics(parts.join(" // "));
        if (!index.has(spaced)) index.set(spaced, key);
      }
    }
  }
  return index;
}

function resolveNameLookupKey(
  name: string,
  data: ScryfallDataMap | null = scryfallDataResolved,
  foldedIndex: Map<string, string> | null = scryfallFoldedNameIndex,
): string {
  const normalized = normalizeCardName(name).toLowerCase();
  if (!data) return normalized;
  if (data[normalized]) return normalized;
  const folded = foldDiacritics(normalized);
  const foldedHit = foldedIndex?.get(folded);
  if (foldedHit) return foldedHit;
  // A combined multi-face name ("Front // Back", a hand-typed glued
  // "Front//Back", or a single-slash "Front/Back") is not itself an export key —
  // multi-face cards are keyed by oracle id, spaced display name, and front-face
  // name. When the combined form misses, fall back to the front face so the card
  // still resolves to its entry. The separator is the first "//", or the first
  // "/" when there is none, as in the engine's `split_composite_name`. A single
  // card whose own name contains a separator ("SP//dr, Piloted by Peni",
  // "Summon: Choco/Mog") is a primary key and already returned above, so it
  // never splits here.
  const separator = normalized.includes("//") ? "//" : "/";
  if (normalized.includes(separator)) {
    const frontFace = normalized.split(separator)[0].trim();
    if (frontFace && frontFace !== normalized) {
      if (data[frontFace]) return frontFace;
      const frontFolded = foldedIndex?.get(foldDiacritics(frontFace));
      if (frontFolded) return frontFolded;
    }
  }
  return normalized;
}

function lookupEntryByName(
  name: string,
  data: ScryfallDataMap | null = scryfallDataResolved,
  foldedIndex: Map<string, string> | null = scryfallFoldedNameIndex,
): ScryfallDataEntry | undefined {
  return data?.[resolveNameLookupKey(name, data, foldedIndex)];
}

export async function fetchCardData(cardName: string): Promise<ScryfallCard> {
  await loadScryfallData();
  const entry = lookupEntryByName(cardName);
  if (!entry) {
    throw new Error(`Card not in local data: "${normalizeCardName(cardName)}"`);
  }
  return {
    name: entry.name,
    mana_cost: entry.mana_cost,
    cmc: entry.cmc,
    type_line: entry.type_line,
    colors: entry.colors,
    color_identity: entry.color_identity,
    keywords: entry.keywords,
  };
}

/**
 * Engine-authoritative fields for a card-search result. The engine owns these
 * (mana value, color identity, legality) — see `crates/engine/src/database/search.rs`.
 */
export interface LocalSearchCardOverrides {
  oracleId?: string;
  name: string;
  cmc: number;
  colorIdentity: string[];
  legalities: Record<string, string>;
}

function localFaceImageUris(face: ScryfallImageFace, art: OracleLocaleArt | null): Record<string, string> | undefined {
  const imageUris: Record<string, string> = {};
  const artCrop = localFaceImageUrl(face, "art_crop", art);
  const normal = localFaceImageUrl(face, "normal", art);
  const small = localFaceImageUrl(face, "small", art);
  const large = localFaceImageUrl(face, "large", art);
  if (artCrop) imageUris.art_crop = artCrop;
  if (normal) imageUris.normal = normal;
  if (small) imageUris.small = small;
  if (large) imageUris.large = large;
  return Object.keys(imageUris).length > 0 ? imageUris : undefined;
}

/**
 * Build a display `ScryfallCard` for an engine search result. Rules data comes
 * from the engine (the `overrides`); presentation data — artwork, printed type
 * line, colors, mana cost, keywords — is hydrated from the already-loaded local
 * image map, keyed by `oracleId` (falling back to name). Requires
 * `loadScryfallData()` to have resolved; returns a usable card even when the
 * image entry is missing (the grid renders a text-tile fallback). Artwork is
 * localized with whatever art is resident for the oracle; this is synchronous
 * and never loads.
 */
export function buildLocalSearchCard(overrides: LocalSearchCardOverrides): ScryfallCard {
  const entry =
    (overrides.oracleId
      ? scryfallDataResolved?.[overrides.oracleId.toLowerCase()]
      : undefined) ?? scryfallDataResolved?.[overrides.name.toLowerCase()];
  const face = entry?.faces[0];
  // Use the same stored-URL funnel as every card sink so deck-builder search
  // preserves exact small/localized URLs rather than reconstructing CDN paths.
  return {
    name: entry?.name ?? overrides.name,
    mana_cost: entry?.mana_cost ?? "",
    cmc: overrides.cmc,
    type_line: entry?.type_line ?? "",
    colors: entry?.colors ?? [],
    color_identity: overrides.colorIdentity,
    keywords: entry?.keywords ?? [],
    legalities: overrides.legalities,
    image_uris: face ? localFaceImageUris(face, canonicalLocaleArt(entry?.oracle_id)) : undefined,
  };
}

function getImageUrl(
  card: ScryfallCard,
  size: ImageSize,
  faceIndex: number,
): string {
  if (card.card_faces?.[faceIndex]?.image_uris?.[size]) {
    return card.card_faces[faceIndex].image_uris![size];
  }
  if (card.image_uris?.[size]) {
    return card.image_uris[size];
  }
  throw new Error("No image URI found for card");
}

export async function fetchCardImageUrl(
  cardName: string,
  faceIndex: number,
  size: ImageSize = "normal",
): Promise<string> {
  return (await fetchCardImageAsset(cardName, faceIndex, size)).src;
}

export async function fetchCardImageAsset(
  cardName: string,
  faceIndex: number,
  size: ImageSize = "normal",
): Promise<CardImageAsset> {
  await loadScryfallData();
  const entry = lookupEntryByName(cardName);
  if (!entry) {
    throw new Error(`Card image not in local data: "${normalizeCardName(cardName)}"`);
  }
  const name = resolveNameLookupKey(cardName);
  const art = await settledLocaleArt(entry.oracle_id);
  return resolveImageAssetWithPrintingFallback(entry, faceIndex, size, name, art);
}

/**
 * Canonical image lookup by Scryfall `oracle_id` + face name.
 *
 * Used for battlefield game objects, which carry `printed_ref` from the
 * engine. This path is preferred over name-based lookup because:
 *   - oracle_id is unambiguous (no front/back-face name asymmetry)
 *   - it resolves images correctly for MDFCs played as Scryfall's back face
 *     (e.g. Mystic Peak from Pinnacle Monk // Mystic Peak)
 *   - it sidesteps the entire class of name-collision bugs
 *
 * `faceIndex` is resolved by matching `faceName` (case-insensitive) against
 * the entry's `face_names` array. If no match (defensive — should not happen
 * if scryfall-data.json was generated alongside the engine's printed_ref),
 * we fall back to face 0.
 */
export async function fetchCardImageByOracleId(
  oracleId: string,
  faceName: string | undefined,
  size: ImageSize = "normal",
): Promise<string> {
  return (await fetchCardImageAssetByOracleId(oracleId, faceName, size)).src;
}

export async function fetchCardImageAssetByOracleId(
  oracleId: string,
  faceName: string | undefined,
  size: ImageSize = "normal",
): Promise<CardImageAsset> {
  const data = await loadScryfallData();
  const key = oracleId.toLowerCase();
  const entry = data?.[key];
  if (!entry) {
    throw new Error(`Card image not in local data: oracle_id "${key}"`);
  }
  const faceIndex = faceName
    ? Math.max(0, entry.face_names.indexOf(faceName.toLowerCase()))
    : 0;
  const art = await settledLocaleArt(entry.oracle_id);
  return resolveImageAssetWithPrintingFallback(entry, faceIndex, size, entry.name, art);
}

function resolveImageAsset(
  entry: ScryfallDataEntry,
  faceIndex: number,
  size: ImageSize,
  diagnosticName: string,
  art: OracleLocaleArt | null,
): CardImageAsset {
  const src = resolveImageUrl(entry, faceIndex, size, diagnosticName, art);
  const remote = remoteImageSource(src, size);
  return {
    src,
    isRotated: isSidewaysFace(entry, faceIndex),
    ...remote,
    semantic: {
      oracleId: entry.oracle_id.toLowerCase(),
      faceIndex,
      alias: diagnosticName.toLowerCase().normalize("NFC"),
    },
  };
}

function isPlaceholderImageUrl(url: string): boolean {
  return url === "https://errors.scryfall.com/soon.jpg";
}

async function resolvePrintingFallback(
  oracleId: string,
  faceIndex: number,
  size: ImageSize,
  art: OracleLocaleArt | null,
): Promise<{ id: string; url: string } | null> {
  for (const printing of await getCardPrintings(oracleId.toLowerCase())) {
    const url = printingImageUrl(printing, faceIndex, size, art);
    if (url) return { id: printing.id, url };
  }
  return null;
}

async function resolveImageAssetWithPrintingFallback(
  entry: ScryfallDataEntry,
  faceIndex: number,
  size: ImageSize,
  diagnosticName: string,
  art: OracleLocaleArt | null,
): Promise<CardImageAsset> {
  const asset = resolveImageAsset(entry, faceIndex, size, diagnosticName, art);
  if (!isPlaceholderImageUrl(asset.src)) return asset;

  const fallback = await resolvePrintingFallback(entry.oracle_id, faceIndex, size, art);
  if (!fallback) return asset;
  return {
    ...asset,
    src: fallback.url,
    ...remoteImageSource(fallback.url, size),
    semantic: { ...asset.semantic, englishPrintingId: fallback.id.toLowerCase() },
  };
}

function resolveImageUrl(
  entry: Pick<ScryfallDataEntry, "faces">,
  faceIndex: number,
  size: ImageSize,
  diagnosticName: string,
  art: OracleLocaleArt | null,
): string {
  const face = entry.faces[faceIndex] ?? entry.faces[0];
  const url = localFaceImageUrl(face, size, art);
  if (!url) {
    throw new Error(`No ${size} image for "${diagnosticName}"`);
  }
  return url;
}

const MANA_COLOR_TO_SCRYFALL: Record<string, string> = {
  White: "w", Blue: "u", Black: "b", Red: "r", Green: "g",
};

export interface TokenSearchFilters {
  power?: number | null;
  toughness?: number | null;
  colors?: string[];
  /// Token creature/artifact/etc. subtypes (e.g. ["Goblin", "Warrior"]).
  /// Threaded into the Scryfall query as `t:<subtype>` clauses so that two
  /// distinct tokens that share a P/T + color shape but differ in type
  /// resolve to distinct art. Scryfall's `t:` matches the full type line,
  /// so `t:goblin t:warrior` narrows; the ladder below relaxes it
  /// progressively when narrow queries miss.
  subtypes?: string[];
  /** Whether the engine token carries any abilities (keywords, granted
   *  abilities, or printed rules text). When false, the Scryfall query is
   *  narrowed with `is:vanilla` so an ability-less engine token resolves to a
   *  vanilla printing — never an arbitrary same-shape printing that carries
   *  extra abilities (e.g. a Doctor Who 1/1 Human token with Ward 2). */
  hasAbilities?: boolean;
  /** Printed keyword base names, lowercased (`["flying"]`, `["first strike"]`).
   *  Narrow the most specific query rung with `kw:` clauses and validate the
   *  local hit, so same-shape tokens with different keywords resolve to
   *  distinct art. Absent for vanilla and rules-text-only tokens. */
  keywords?: string[];
}

export async function fetchTokenImageUrl(
  tokenName: string,
  size: ImageSize = "normal",
  filters?: TokenSearchFilters,
): Promise<string> {
  const localUrl = await fetchTokenImageFromLocal(tokenName, size, filters);
  if (localUrl) return localUrl;

  const colorClause = buildTokenColorClause(filters?.colors);
  const subtypes = filters?.subtypes ?? [];

  // Progressive fallback ladder:
  //   0. (keywords present only) Full shape plus `kw:` clauses.
  //   1. Most specific: name + P/T + colors + every subtype.
  //   2. Drop trailing subtypes one at a time (keeps the leading subtype
  //      longest — for MTG creature tokens the first subtype is the race
  //      (e.g. "Spirit" in "Spirit Soldier"), and Scryfall token printings
  //      most reliably index the race rather than the class).
  //   3. Drop subtypes entirely.
  //   4. Drop P/T (existing fallback shape).
  // Each step relaxes exactly one axis. Stop at the first non-empty hit.
  //
  // When the engine token has no abilities (`hasAbilities === false`), every
  // rung above is narrowed with `is:vanilla`, and a single terminal
  // last-resort rung — identical shape to the widest rung but WITHOUT
  // `is:vanilla` — is appended. That guarantees a vanilla token resolves to a
  // vanilla printing whenever one exists, while still degrading gracefully (to
  // pre-fix behavior) for a token type whose only printings carry abilities,
  // rather than producing no image at all. See issue #502.
  const vanillaOnly = filters?.hasAbilities === false;
  const keywords = filters?.keywords ?? [];
  const queries: string[] = [];
  if (keywords.length > 0) {
    // Most specific rung: full shape plus `kw:` clauses, so same-shape
    // tokens with different keywords resolve to distinct art. A miss (an
    // engine keyword Scryfall does not know, or no such printing) costs one
    // query and degrades to the ladder below — never to no image.
    queries.push(
      buildTokenQuery(
        tokenName,
        filters?.power,
        filters?.toughness,
        colorClause,
        subtypes,
        vanillaOnly,
        keywords,
      ),
    );
  }
  for (let n = subtypes.length; n >= 0; n--) {
    queries.push(
      buildTokenQuery(
        tokenName,
        filters?.power,
        filters?.toughness,
        colorClause,
        subtypes.slice(0, n),
        vanillaOnly,
      ),
    );
  }
  if (filters?.power != null || filters?.toughness != null) {
    queries.push(
      buildTokenQuery(tokenName, null, null, colorClause, [], vanillaOnly),
    );
  }
  if (vanillaOnly) {
    // Terminal last-resort rung: same shape as the widest rung, `is:vanilla`
    // dropped. Reached only when no vanilla printing of any relaxed shape
    // matched — degrades to pre-fix behavior instead of a missing image.
    queries.push(buildTokenQuery(tokenName, null, null, colorClause, [], false));
  }

  for (const query of queries) {
    const url = `https://api.scryfall.com/cards/search?q=${encodeURIComponent(query)}&order=released&dir=desc`;
    const response = await rateLimitedFetch(url);
    if (!response.ok) continue;
    const data: ScryfallSearchResponse = await response.json();
    if (data.data.length > 0) {
      return getImageUrl(data.data[0], size, 0);
    }
  }

  throw new Error(`No token image found for "${tokenName}"`);
}

export interface TokenImageAssetByRef {
  src: string;
  faceIndex: number;
}

export async function fetchTokenImageAssetByRef(
  ref: TokenImageRef,
  size: ImageSize = "normal",
): Promise<TokenImageAssetByRef | null> {
  const data = await loadTokenImagesData();
  if (!data) return null;

  const idEntry = data[`scryfall:${ref.scryfall_id.toLowerCase()}`];
  if (idEntry) {
    const faceIndex = ref.face_name
      ? Math.max(0, idEntry.face_names.indexOf(ref.face_name.toLowerCase()))
      : 0;
    return { src: resolveImageUrl(idEntry, faceIndex, size, idEntry.name, await settledLocaleArt(idEntry.oracle_id)), faceIndex };
  }

  if (ref.scryfall_oracle_id) {
    const faceKey = ref.face_name?.toLowerCase() ?? "";
    const oracleEntry = data[`oracle:${ref.scryfall_oracle_id.toLowerCase()}:${faceKey}`];
    if (oracleEntry) {
      const faceIndex = ref.face_name
        ? Math.max(0, oracleEntry.face_names.indexOf(ref.face_name.toLowerCase()))
        : 0;
      return { src: resolveImageUrl(oracleEntry, faceIndex, size, oracleEntry.name, await settledLocaleArt(oracleEntry.oracle_id)), faceIndex };
    }
  }

  return null;
}

export async function fetchTokenImageByRef(
  ref: TokenImageRef,
  size: ImageSize = "normal",
): Promise<string | null> {
  return (await fetchTokenImageAssetByRef(ref, size))?.src ?? null;
}

async function fetchTokenImageFromLocal(
  tokenName: string,
  size: ImageSize,
  filters?: TokenSearchFilters,
): Promise<string | null> {
  const data = await loadScryfallData();
  const key = `token:${tokenName.toLowerCase()}`;
  const entry = data?.[key];
  if (!entry) return null;
  // The local map holds ONE printing per token name (last bulk row wins),
  // so the hit is only usable when it matches the requested shape — a 1/1
  // Goblin must not serve the stored 2/1-haste art, nor a white Spirit the
  // stored blue one. On any mismatch, fall through to the remote ladder.
  if (filters && !tokenLocalEntryMatches(entry, filters)) return null;
  const face = entry.faces[0];
  return localFaceImageUrl(face, size, await settledLocaleArt(entry.oracle_id)) ?? null;
}

/**
 * Whether a local `token:` entry may serve a filtered token lookup. Every
 * axis the filters constrain must agree; unconstrained axes (null power for
 * a noncreature token, absent colors, no keywords) are skipped. Unknown
 * filter values never match — they fall through to the remote ladder rather
 * than serving possibly-wrong art.
 */
function tokenLocalEntryMatches(
  entry: ScryfallDataEntry,
  filters: TokenSearchFilters,
): boolean {
  if (filters.power != null && String(entry.power ?? "") !== String(filters.power)) {
    return false;
  }
  if (
    filters.toughness != null
    && String(entry.toughness ?? "") !== String(filters.toughness)
  ) {
    return false;
  }
  if (filters.colors != null) {
    const wanted = new Set(
      filters.colors.map((c) => (MANA_COLOR_TO_SCRYFALL[c] ?? "").toLowerCase()),
    );
    wanted.delete("");
    const actual = new Set((entry.colors ?? []).map((c) => c.toLowerCase()));
    if (wanted.size !== actual.size || ![...wanted].every((c) => actual.has(c))) {
      return false;
    }
  }
  if (filters.subtypes != null && filters.subtypes.length > 0) {
    const typeLine = (entry.type_line ?? "").toLowerCase();
    if (!filters.subtypes.every((s) => typeLine.includes(s.toLowerCase()))) {
      return false;
    }
  }
  if (filters.hasAbilities === false && !tokenEntryIsVanilla(entry)) {
    return false;
  }
  if (filters.keywords != null && filters.keywords.length > 0) {
    const entryKeywords = new Set((entry.keywords ?? []).map((k) => k.toLowerCase()));
    if (!filters.keywords.every((k) => entryKeywords.has(k.toLowerCase()))) {
      return false;
    }
  }
  return true;
}

function tokenEntryIsVanilla(entry: ScryfallDataEntry): boolean {
  return (
    (entry.keywords?.length ?? 0) === 0 && (entry.oracle_text?.trim() ?? "") === ""
  );
}

function buildTokenQuery(
  name: string,
  power: number | null | undefined,
  toughness: number | null | undefined,
  colorClause: string,
  subtypes: string[],
  vanillaOnly: boolean,
  keywords: string[] = [],
): string {
  let query = `t:token !"${name}"`;
  if (power != null) query += ` pow=${power}`;
  if (toughness != null) query += ` tou=${toughness}`;
  query += colorClause;
  for (const s of subtypes) {
    // Scryfall's `t:` is case-insensitive and matches the full type line.
    // Quote to defend against subtypes with spaces (e.g. multi-word
    // creature types from supplemental sets).
    query += ` t:"${s.toLowerCase()}"`;
  }
  for (const k of keywords) {
    // `kw:` matches a printing carrying the keyword (any parameterization).
    // Quoted for multi-word keywords ("first strike").
    query += ` kw:"${k.toLowerCase().replace(/"/g, "")}"`;
  }
  // `is:vanilla` (a documented Scryfall predicate — a card with no abilities)
  // narrows the search to ability-less printings so an ability-less engine
  // token never resolves to an arbitrary same-shape printing carrying extra
  // abilities. The caller decides per-rung whether it applies — the terminal
  // last-resort rung deliberately drops it. See issue #502.
  if (vanillaOnly) query += ` is:vanilla`;
  return query;
}

function buildTokenColorClause(colors: string[] | undefined | null): string {
  if (colors == null) return "";
  const colorStr = colors.map((c) => MANA_COLOR_TO_SCRYFALL[c] ?? "").join("");
  return colorStr ? ` c=${colorStr}` : " c=c";
}

/** Get the best image URI for a card (handles double-faced cards). */
export function getCardImageSmall(card: ScryfallCard): string {
  return card.image_uris?.small
    ?? card.card_faces?.[0]?.image_uris?.small
    ?? "";
}

export interface OwnerArtLookup {
  cardName: string;
  oracleId?: string;
  faceName?: string;
  faceIndex: number;
  language?: string;
  offline: boolean;
  finishedPrinting?: { setCode: string; collectorNumber: string };
}

export interface OwnerArtAuthority {
  key: string;
  oracleId: string | null;
  faceIndex: number;
  printings: PrintingEntry[] | null;
  singleton: PrintingEntry | undefined;
  isRotated: boolean;
  isFlip: boolean;
}

export interface OwnerArtCatalogReader {
  read(input: OwnerArtLookup): OwnerArtAuthority;
  prepare(input: OwnerArtLookup): Promise<void>;
  prepareLocale(language: string, oracleId: string, offline: boolean): Promise<void>;
  imageUrl(printing: PrintingEntry, faceIndex: number, size: ImageSize, language: string, oracleId: string): string | null;
  subscribe(listener: () => void | Promise<void>): () => void;
  release(): void;
}

const ownerArtListeners = new Set<() => void | Promise<void>>();

function notifyOwnerArtReadiness(): void {
  if (scryfallDataResolved) {
    ownerMain.snapshot = null;
    ownerIndexedMain = null;
    ownerFoldedIndex = null;
  }
  if (printingsDataResolved) {
    for (const shard of ownerPrintingsShards.values()) shard.resource.snapshot = null;
  }
  if (singletonPrintingsResolved) ownerSingletons.snapshot = null;
  for (const listener of ownerArtListeners) {
    try {
      void Promise.resolve(listener()).catch(() => {});
    } catch {
      // Observers cannot change canonical loader success or block later observers.
    }
  }
}

type OwnerAcquisitionOutcome = "ready" | "cache-only" | "unavailable" | "discarded";

interface OwnerResource<T> {
  snapshot: T | null;
  pending: Promise<OwnerAcquisitionOutcome> | null;
  consumers: Map<object, () => boolean>;
  idleTimer: ReturnType<typeof setTimeout> | null;
}

const OWNER_ART_IDLE_GRACE_MS = 2000;

function emptyOwnerResource<T>(): OwnerResource<T> {
  return { snapshot: null, pending: null, consumers: new Map(), idleTimer: null };
}

const ownerMain = emptyOwnerResource<ScryfallDataMap>();

/**
 * One private resource per shard of a per-oracle family (printings, or one locale's art). Its
 * snapshot keeps only the values of the oracles requested through it (`wanted`), each as the
 * shard stores it (`absent()` for an oracle the shard lacks); the parsed shard is dropped once
 * those values are taken. An admitted value keeps its identity when later oracles join.
 */
interface OwnerShard<V> {
  resource: OwnerResource<ReadonlyMap<string, V>>;
  wanted: Set<string>;
}

/** What reading one private shard needs. */
interface OwnerShardRead<V> {
  url: string;
  admit: (value: unknown) => value is Readonly<Record<string, V>>;
  absent: () => V;
  /** Canonical data that supersedes the whole private shard (`prepareOwnerResource`). */
  resident: () => boolean;
}

/** Private printings shard resources, by shard URL. */
const ownerPrintingsShards = new Map<string, OwnerShard<PrintingEntry[]>>();
/** Private locale-art shard resources, by shard URL (one language each). */
const ownerLocaleArtShards = new Map<string, OwnerShard<OracleLocaleArt>>();

function ownerShardSnapshot<V>(
  owner: OwnerShard<V>,
  shard: Readonly<Record<string, V>>,
  absent: () => V,
): ReadonlyMap<string, V> {
  const values = new Map(owner.resource.snapshot ?? []);
  for (const oracleId of owner.wanted) {
    if (!values.has(oracleId)) values.set(oracleId, Object.hasOwn(shard, oracleId) ? shard[oracleId] : absent());
  }
  return values;
}

/**
 * The oracle's printings list for owner admission: resident canonical data
 * (`residentOraclePrintings`) supersedes the private shard snapshot. `[]` when
 * no shard can hold the id; `undefined` while nothing holds the list.
 */
function ownerOraclePrintings(oracleId: string): PrintingEntry[] | undefined {
  const resident = residentOraclePrintings(oracleId);
  if (resident) return resident;
  const shardKey = printingsShardKey(oracleId);
  if (shardKey === null) return [];
  return ownerPrintingsShards.get(printingsShardUrl(shardKey))?.resource.snapshot?.get(oracleId);
}

/**
 * The oracle's art in `language` for owner admission: canonical art (`residentLocaleArt`)
 * supersedes the private shard snapshot. `null` when there is none to apply (a language
 * without an art family, English included; an id no shard can hold; a shard the server
 * does not serve; or nothing read yet).
 */
function ownerOracleLocaleArt(language: string, oracleId: string): OracleLocaleArt | null {
  const id = oracleId.toLowerCase();
  const resident = residentLocaleArt(language, id);
  if (resident !== undefined) return resident;
  const shard = localeArtShardOf(language, id);
  return shard === null ? null : ownerLocaleArtShards.get(shard.url)?.resource.snapshot?.get(id) ?? null;
}
const ownerSingletons = emptyOwnerResource<Record<string, unknown>>();
const ownerSnapshotIds = new WeakMap<object, number>();
let nextOwnerSnapshotId = 0;
let ownerIndexedMain: ScryfallDataMap | null = null;
let ownerFoldedIndex: Map<string, string> | null = null;

function ownerSnapshotId(snapshot: object | null): number {
  if (!snapshot) return 0;
  let id = ownerSnapshotIds.get(snapshot);
  if (id === undefined) {
    id = ++nextOwnerSnapshotId;
    ownerSnapshotIds.set(snapshot, id);
  }
  return id;
}

function hasOnlineOwnerConsumer<T>(resource: OwnerResource<T>): boolean {
  for (const canFetch of resource.consumers.values()) {
    if (canFetch()) return true;
  }
  return false;
}

function retainOwnerResource<T>(
  resource: OwnerResource<T>,
  consumer: object,
  canFetch: () => boolean,
  onIdle: () => void,
): () => void {
  if (resource.idleTimer !== null) {
    clearTimeout(resource.idleTimer);
    resource.idleTimer = null;
  }
  resource.consumers.set(consumer, canFetch);
  return () => {
    if (!resource.consumers.delete(consumer) || resource.consumers.size > 0) return;
    resource.idleTimer = setTimeout(() => {
      resource.idleTimer = null;
      if (resource.consumers.size > 0) return;
      resource.snapshot = null;
      onIdle();
    }, OWNER_ART_IDLE_GRACE_MS);
  };
}

interface OwnerAcquisitionOptions<T> {
  /** Whether a snapshot answers this caller; by default any snapshot does. */
  covers?: (snapshot: T) => boolean;
  /** The slot pool this acquisition holds while it reads and parses. */
  slots?: ShardSlots;
}

async function prepareOwnerResource<T>(
  resource: OwnerResource<T>,
  url: string,
  offline: boolean,
  resident: () => boolean,
  parse: (value: unknown) => T | null,
  options: OwnerAcquisitionOptions<T> = {},
): Promise<void> {
  if (resident()) {
    resource.snapshot = null;
    return;
  }
  const { covers = () => true, slots } = options;
  const covered = () => resource.snapshot !== null && covers(resource.snapshot);
  if (covered() || resource.consumers.size === 0) return;
  if (resource.pending) {
    const outcome = await resource.pending;
    if (
      (outcome === "cache-only" && !offline && hasOnlineOwnerConsumer(resource)
        || outcome === "discarded" && resource.consumers.size > 0
        || outcome === "ready")
      && !covered() && !resident()
    ) {
      await prepareOwnerResource(resource, url, offline, resident, parse, options);
    }
    return;
  }
  const pending = (async (): Promise<OwnerAcquisitionOutcome> => {
    await slots?.acquire();
    try {
      return await acquireOwnerSnapshot(resource, url, offline, resident, parse);
    } finally {
      slots?.release();
    }
  })();
  resource.pending = pending;
  try {
    await pending;
  } finally {
    if (resource.pending === pending) resource.pending = null;
  }
}

async function acquireOwnerSnapshot<T>(
  resource: OwnerResource<T>,
  url: string,
  offline: boolean,
  resident: () => boolean,
  parse: (value: unknown) => T | null,
): Promise<OwnerAcquisitionOutcome> {
  let snapshot: T | null = null;
  let networkAttempted = false;
  try {
    const cached = await globalThis.caches?.match(url);
    if (resource.consumers.size === 0) return "discarded";
    if (cached?.ok) snapshot = parse(await cached.json());
  } catch {
    // CacheStorage may be unavailable or denied. Reads never create a bucket.
  }
  if (!snapshot && !offline && hasOnlineOwnerConsumer(resource) && !resident()) {
    networkAttempted = true;
    try {
      const privateUrl = new URL(url, globalThis.location?.href ?? "http://localhost/");
      privateUrl.searchParams.set("phase-owner-art", "1");
      const response = await fetch(privateUrl.href, { cache: "no-store" });
      if (resource.consumers.size === 0) return "discarded";
      if (response.ok) snapshot = parse(await response.json());
    } catch {
      // A failed online attempt is retryable only on a new meaningful attempt.
    }
  }
  if (resident()) {
    resource.snapshot = null;
    return "ready";
  }
  if (resource.consumers.size === 0) return "discarded";
  if (!snapshot) return networkAttempted ? "unavailable" : "cache-only";
  resource.snapshot = snapshot;
  notifyOwnerArtReadiness();
  return "ready";
}

/**
 * Owner admission reads resident canonical snapshots or isolated private snapshots.
 * It never starts/joins canonical loaders, writes their caches, or revalidates
 * persistent metadata. Cold online resources use a query-separated no-store URL;
 * offline resources use CacheStorage.match only. Each private resource
 * (scryfall-data, singletons, one per printings shard, one per locale-art shard)
 * is shared across mounts. Resident canonical data supersedes it: a resident full
 * catalog, scryfall-data map or singletons map drops its snapshot. Printings and
 * locale art are read per oracle: canonical first (`residentOraclePrintings`,
 * `residentLocaleArt`), otherwise the private resource of the oracle's shard.
 * That resource keeps only the values of the oracles requested through it, and
 * reads its shard in a slot of the pool it shares with the canonical shard
 * reader (`PARSED_SHARD_LIMIT`). A reader leases one printings shard and one
 * locale shard at a time. Each reader retains its prepared resources until release(); its current
 * locale replaces the previous locale lease. A prepare that release() or a newer
 * prepare superseded while it awaited leases nothing further. Last-consumer
 * release keeps settled data for 2000 ms to cover rapid remounts/toggles, then
 * drops snapshots, name indexes and unused locale and printings-shard entries.
 * In-flight completions with no consumers are discarded.
 * Online callers joining a cache-only miss coalesce one online acquisition;
 * failed online attempts do not automatically retry. Network permission is checked
 * against live consumers immediately before fetch, including caller connectivity.
 */
export function createOwnerArtCatalogReader(canFetchNetwork: () => boolean = () => true): OwnerArtCatalogReader {
  const consumer = {};
  const leases = new Map<object, () => void>();
  let offline = true;
  const localeLease: { current: object | null } = { current: null };
  const printingsLease: { current: object | null } = { current: null };
  // Bumped by release() and every prepare(): an awaited prepare that finds it moved on is stale.
  let generation = 0;
  const retain = <T>(resource: OwnerResource<T>, onIdle: () => void) => {
    if (!leases.has(resource)) {
      leases.set(resource, retainOwnerResource(resource, consumer, () => !offline && canFetchNetwork(), onIdle));
    }
  };
  const mainSnapshot = () => {
    if (scryfallDataResolved) {
      ownerMain.snapshot = null;
      ownerIndexedMain = null;
      ownerFoldedIndex = null;
      return scryfallDataResolved;
    }
    return ownerMain.snapshot;
  };
  const lookupOracle = (input: OwnerArtLookup, main: ScryfallDataMap | null): string | null => {
    if (input.oracleId) return input.oracleId.toLowerCase();
    let index = scryfallFoldedNameIndex;
    if (main && main !== scryfallDataResolved) {
      if (ownerIndexedMain !== main) {
        ownerIndexedMain = main;
        ownerFoldedIndex = buildFoldedNameIndex(main);
      }
      index = ownerFoldedIndex;
    }
    return lookupEntryByName(input.cardName, main, index)?.oracle_id.toLowerCase() ?? null;
  };
  /** Leases and prepares the private shard resource `read` names for `oracleId`, releasing the
   *  family's previous lease; `read` null (canonical data answers, or no shard) only releases. */
  const prepareOracleShard = async <V>(
    shards: Map<string, OwnerShard<V>>,
    lease: { current: object | null },
    read: OwnerShardRead<V> | null,
    oracleId: string,
    effectiveOffline: boolean,
  ) => {
    let shard = read === null ? undefined : shards.get(read.url);
    if (read !== null && !shard) {
      shard = { resource: emptyOwnerResource(), wanted: new Set() };
      shards.set(read.url, shard);
    }
    if (lease.current && lease.current !== shard?.resource) {
      leases.get(lease.current)?.();
      leases.delete(lease.current);
      lease.current = null;
    }
    if (read === null || !shard) return;
    const current = shard;
    const { url } = read;
    current.wanted.add(oracleId);
    lease.current = current.resource;
    retain(current.resource, () => {
      if (shards.get(url) === current) shards.delete(url);
    });
    await prepareOwnerResource(current.resource, url, effectiveOffline, read.resident,
      (value) => read.admit(value) ? ownerShardSnapshot(current, value, read.absent) : null,
      { covers: (values) => values.has(oracleId), slots: parsedShardSlots });
  };
  const preparePrintings = (oracleId: string, effectiveOffline: boolean) => {
    const shardKey = residentOraclePrintings(oracleId) === undefined ? printingsShardKey(oracleId) : null;
    return prepareOracleShard(ownerPrintingsShards, printingsLease, shardKey === null ? null : {
      url: printingsShardUrl(shardKey),
      admit: (value): value is PrintingsShard => isPrintingsShard(value, shardKey),
      absent: () => [],
      resident: () => printingsDataResolved !== null,
    }, oracleId, effectiveOffline);
  };
  return {
    read(input) {
      const main = mainSnapshot();
      const oracleId = lookupOracle(input, main);
      const printings = oracleId ? ownerOraclePrintings(oracleId) : undefined;
      const entry = oracleId ? main?.[oracleId] : undefined;
      const namedFace = input.faceName ? entry?.face_names.indexOf(input.faceName.toLowerCase()) : undefined;
      const faceIndex = namedFace !== undefined && namedFace >= 0 ? namedFace : input.faceIndex;
      const singleton = input.finishedPrinting && oracleId
        ? singletonPrinting(singletonPrintingsResolved ?? ownerSingletons.snapshot, oracleId)
        : undefined;
      return {
        key: JSON.stringify([oracleId, faceIndex, ownerSnapshotId(main), ownerSnapshotId(printingsDataResolved),
          ownerSnapshotId(oracleId ? ownerOracleLocaleArt(input.language ?? "en", oracleId) : null), ownerSnapshotId(singleton ?? null)]),
        singleton,
        oracleId,
        faceIndex,
        printings: printings === undefined ? null : selectablePrintings(printings),
        isRotated: entry ? isSidewaysFace(entry, faceIndex) : false,
        isFlip: isFlipLayout(entry?.layout),
      };
    },
    async prepare(input) {
      const prepared = ++generation;
      offline = input.offline;
      retain(ownerMain, () => {
        ownerIndexedMain = null;
        ownerFoldedIndex = null;
      });
      const requested = input.oracleId ? input.oracleId.toLowerCase() : null;
      await Promise.all([
        prepareOwnerResource(ownerMain, __SCRYFALL_DATA_URL__, input.offline,
          () => scryfallDataResolved !== null, admitScryfallDataMap),
        requested === null ? undefined : preparePrintings(requested, input.offline),
      ]);
      // A name-only lookup learns its oracle from scryfall-data.
      const resolved = requested ?? lookupOracle(input, mainSnapshot());
      // A stale prepare must not switch the shard lease of the input that superseded it.
      if (prepared !== generation) return;
      if (resolved !== null && resolved !== requested) await preparePrintings(resolved, input.offline);
      if (prepared !== generation) return;
      const source = input.finishedPrinting;
      if (!source || selectablePrintings(ownerOraclePrintings(input.oracleId?.toLowerCase() ?? "") ?? []).some(
        (printing) => printing.set === source.setCode && printing.collector_number === source.collectorNumber,
      )) return;
      if (!leases.has(ownerMain)) return;
      retain(ownerSingletons, () => {});
      await prepareOwnerResource(ownerSingletons, __SCRYFALL_PRINTINGS_SINGLETONS_URL__, input.offline,
        () => singletonPrintingsResolved !== null, (value) => isNonEmptyRecord(value) ? value : null);
    },
    async prepareLocale(language, oracleId, effectiveOffline) {
      offline = effectiveOffline;
      const id = oracleId.toLowerCase();
      // Canonical art supersedes the private copy per oracle. A language without an art family
      // (English included) has none to read: `residentLocaleArt` answers `null` for it.
      const shard = residentLocaleArt(language, id) === undefined ? localeArtShardOf(language, id) : null;
      await prepareOracleShard(ownerLocaleArtShards, localeLease, shard === null ? null : {
        url: shard.url,
        admit: (value): value is LocaleArtShard => isLocaleArtShard(value, shard.shardKey),
        absent: () => NO_LOCALE_ART,
        // Canonical residency is per oracle, so no canonical state supersedes a whole private
        // shard; `read` and `imageUrl` prefer canonical art per oracle (`ownerOracleLocaleArt`).
        resident: () => false,
      }, id, effectiveOffline);
    },
    imageUrl(printing, faceIndex, size, language, oracleId) {
      return printingImageUrl(printing, faceIndex, size, ownerOracleLocaleArt(language, oracleId));
    },
    subscribe(listener) {
      ownerArtListeners.add(listener);
      return () => ownerArtListeners.delete(listener);
    },
    release() {
      generation += 1;
      offline = true;
      for (const release of leases.values()) release();
      leases.clear();
      localeLease.current = null;
      printingsLease.current = null;
    },
  };
}
