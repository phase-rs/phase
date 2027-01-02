import type { CommanderCandidatesRequest, CommanderDeckComposition, CommanderInferenceRow } from "../adapter/engine-queries";
import type {
  DeckCopyLimit,
  FormatConfig,
  GameFormat,
  HordeSeating,
  ManaColor,
  MatchType,
  SideboardPolicy,
  TokenCharacteristics,
  TokenImageRef,
  TokenPtProvenance,
} from "../adapter/types";
import { getSharedAdapter } from "../adapter/wasm-adapter";
import {
  buildLocalSearchCard,
  loadScryfallData,
  type ScryfallCard,
} from "./scryfall";

/**
 * The UI's engine queries outside a game. Every call runs on the shared
 * adapter's engine (the worker, or its main-thread fallback when no worker could
 * start); this module never loads `@wasm/engine` itself, because a second
 * engine instance in the tab is enough to exhaust iOS Safari's memory.
 */
const engine = () => getSharedAdapter();

export function getAmountAssignmentControls(
  rows: [max: number, amount: number][],
  maxTotal?: number,
  minTotal?: number,
) {
  return engine().query("amountAssignmentControls", rows, maxTotal, minTotal);
}

export async function getCardFaceData(cardName: string) {
  return engine().getCardFaceData(cardName);
}

/** A localized card face from a per-language content-i18n sidecar. Fields are
 *  optional — absent fields fall back to the engine's English text. Mirrors the
 *  `LocalizedFace` struct emitted by `oracle-gen --sidecar-dir`. */
export interface LocalizedFace {
  name?: string;
  oracle_text?: string;
  type_line?: string;
}

const cardLocalePromises = new Map<string, Promise<Map<string, LocalizedFace>>>();

/**
 * Lazily fetch the per-locale card-content sidecar (`card-data.<lng>.json`) once,
 * into a Map keyed by lowercased canonical card name (the same key the engine's
 * `face_index` uses). English needs no sidecar. A missing sidecar (e.g. 404 for a
 * locale not yet published) resolves to an empty map so callers fall back to
 * English per-field — content localization is best-effort display data, never a
 * hard dependency.
 */
export async function ensureCardLocale(lang: string): Promise<Map<string, LocalizedFace>> {
  if (lang === "en") return new Map();
  let promise = cardLocalePromises.get(lang);
  if (!promise) {
    promise = (async () => {
      const url = __CARD_DATA_LOCALE_URL_TEMPLATE__.replace("{lng}", lang);
      const resp = await fetch(url);
      if (!resp.ok) return new Map<string, LocalizedFace>();
      const obj = (await resp.json()) as Record<string, LocalizedFace>;
      return new Map(Object.entries(obj));
    })().catch(() => new Map<string, LocalizedFace>());
    cardLocalePromises.set(lang, promise);
  }
  return promise;
}

/**
 * A deck-builder card search. Mirrors the engine's `CardSearchQuery`
 * (`crates/engine/src/database/search.rs`). All fields optional; an empty query
 * matches nothing — callers gate on "has criteria" first.
 */
export interface CardSearchQuery {
  text?: string;
  /** WUBRG color letters the card's colors must include (superset match). */
  colors?: string[];
  /** A type word (core type, supertype, or subtype). */
  type?: string;
  cmcMax?: number;
  /** Set codes; card must have a printing in at least one. */
  sets?: string[];
  /** Optional allowed color-identity set (subset match); colorless always passes. */
  colorIdentityWithin?: ManaColor[];
  /** CR 903.4b: colors a card may need beyond `colorIdentityWithin` (open pre-game choices). */
  colorIdentityWildcards?: number;
  /** A legality-format key (e.g. `"modern"`); card must be legal in it. */
  legalFormat?: string;
  limit?: number;
}

/** Engine result shape — rules data only (see `CardSearchResult` in the engine). */
interface EngineCardSearchResult {
  name: string;
  oracle_id: string | null;
  mana_value: number;
  color_identity: string[];
  legalities: Record<string, string>;
}

interface EngineCardSearchResults {
  results: EngineCardSearchResult[];
  total: number;
}

/**
 * Search the local card database through the engine. The engine is the single
 * authority for the rules data search filters on (legality, sets, types, mana
 * value, colors); the frontend hydrates artwork and type lines from the local
 * Scryfall image map. No network search ever leaves the device.
 */
export async function searchCards(
  query: CardSearchQuery,
): Promise<{ cards: ScryfallCard[]; total: number }> {
  // Hydration of artwork/type line needs the image map resolved.
  await loadScryfallData();
  const { results, total } = (await engine().query("searchCards", {
    text: query.text ?? "",
    colors: query.colors ?? [],
    type_line: query.type ?? "",
    cmc_max: query.cmcMax ?? null,
    sets: query.sets ?? [],
    color_identity_within: query.colorIdentityWithin ?? null,
    color_identity_wildcards: query.colorIdentityWildcards ?? null,
    legal_format: query.legalFormat ?? null,
    limit: query.limit ?? null,
  })) as EngineCardSearchResults;

  const cards = results.map((result) =>
    buildLocalSearchCard({
      oracleId: result.oracle_id ?? undefined,
      name: result.name,
      cmc: result.mana_value,
      colorIdentity: result.color_identity,
      legalities: result.legalities,
    }),
  );
  return { cards, total };
}

/** An official WotC ruling: date + body text. Mirrors the Rust `Ruling` struct. */
export interface CardRuling {
  date: string;
  text: string;
}

/** Archetype classification from phase-ai. The engine is the single authority —
 *  never compute archetype client-side. */
export type DeckArchetype = "Aggro" | "Midrange" | "Control" | "Combo" | "Ramp";

export interface DeckProfileResult {
  archetype: DeckArchetype;
  confidence: "Pure" | "Hybrid";
  /** Present only when `confidence === "Hybrid"`. */
  secondary?: DeckArchetype;
}

/** Classify a deck's archetype from a flat list of card names. */
export async function classifyDeck(cardNames: string[]): Promise<DeckProfileResult> {
  return (await engine().query("classifyDeck", cardNames)) as DeckProfileResult;
}

export async function isCardCommanderEligibleForFormat(
  name: string,
  format: GameFormat,
): Promise<boolean> {
  return engine().query("isCardCommanderEligibleForFormat", name, format);
}

/** The engine's longest match structure for `format`; Bo3 must never be offered above it. */
export async function bestOfThreeCeilingForFormat(format: GameFormat): Promise<MatchType> {
  return (await engine().query("bestOfThreeCeilingForFormat", format)) as MatchType;
}

/** Who supplies a format's deck; mirrors the engine's `DeckSupply` wire strings. */
export type DeckSupply = "PlayerBuilt" | "EngineFixed" | "HostPile";

/** The engine's answer to who supplies `format`'s deck. */
export async function deckSupplyForFormat(format: GameFormat): Promise<DeckSupply> {
  return (await engine().query("deckSupplyForFormat", format)) as DeckSupply;
}

/**
 * CR 702.124: Of `candidates`, which can legally pair with `firstCommander` as a
 * co-commander? The engine is the single authority for the partner family
 * (Partner, Partner with [Name], Friends Forever, Character Select, Doctor's
 * Companion, Choose a Background) — the frontend never re-derives these rules.
 *
 * `draftSetCodes` is every set whose draft boosters this deck's draft CONTAINED,
 * or an empty array for constructed play. CR 903.13f(3) extends the partner
 * ability at deckbuilding "if the draft contained draft boosters from Commander
 * Masters" — a property of the DRAFT, not of a card. A LIST because that rule
 * asks about containment: a mixed draft that opened Commander Masters boosters
 * among others contained them, and the grant is in force. The client passes the
 * set codes through and the engine decides what they grant; which sets grant
 * what is engine knowledge and must never be mirrored here.
 */
export async function commanderPartnerCandidates(
  firstCommander: string,
  candidates: string[],
  draftSetCodes: readonly string[],
): Promise<string[]> {
  return (await engine().query(
    "commanderPartnerCandidates",
    firstCommander,
    candidates,
    [...draftSetCodes],
  )) as string[];
}

export type SignatureSpellSelectionPolicy =
  | { type: "None" }
  | { type: "Required"; data: { candidates: string[] } };

/** Returns the engine-authored Oathbreaker signature-spell selection policy. */
export async function signatureSpellSelectionPolicy(
  request: unknown,
): Promise<SignatureSpellSelectionPolicy> {
  return (await engine().query("signatureSpellSelectionPolicy", request)) as SignatureSpellSelectionPolicy;
}

export type { CommanderCandidatesRequest, CommanderDeckComposition } from "../adapter/engine-queries";

/** Returns the engine-approved commander candidates in deck order. */
export async function commanderCandidates(
  request: CommanderCandidatesRequest,
  composition: CommanderDeckComposition,
): Promise<string[]> {
  return (await engine().query("commanderCandidates", request, composition)) as string[];
}

/** Asks the engine to infer a commander from the unmarked main deck. */
export async function inferCommander(
  main: readonly CommanderInferenceRow[],
  ...format: [selectedFormat?: GameFormat]
): Promise<string | null> {
  return engine().query("inferCommander", main, ...format);
}

/** Returns the engine-approved Commander-family companion candidates. */
export async function companionCandidates(request: unknown): Promise<string[]> {
  return (await engine().query("companionCandidates", request)) as string[];
}

/**
 * CR 702.139a: Query the engine whether a card has the Companion keyword ability.
 * The engine is the single authority on whether a card is a Companion.
 */
export async function isCardCompanion(cardName: string): Promise<boolean> {
  return Boolean(await engine().query("isCardCompanion", cardName));
}

/**
 * Engine-owned deck-construction unions, re-exported so deck-builder callers
 * keep a single import site. `DeckCopyLimit` is a card's / format's copy
 * ceiling (CR 100.2a / CR 903.5b) and `SideboardPolicy` a format's sideboard
 * rule (CR 100.4a). Both are discriminated unions whose unit variants carry no
 * `data` field — always switch on `type`, never destructure `data`
 * unconditionally. The engine is the single authority; the frontend never
 * re-parses Oracle text or hardcodes a cap.
 */
export type { DeckCopyLimit, SideboardPolicy } from "../adapter/types";

/**
 * CR 100.2a / CR 903.5b: How many copies of a card a deck built under
 * `formatConfig` may hold across main deck, sideboard, and command zone
 * combined (CR 100.4a).
 *
 * This is the resolved ceiling — the engine has already applied the basic-land
 * exemption, the printed override, and the format default. Compare a combined
 * count against it directly; never re-derive four-of / singleton client-side.
 *
 * Pass the registry's `default_config`, not a bare format string: only the
 * config carries a custom format's declared copy limit.
 */
export async function maxDeckCopies(
  name: string,
  formatConfig: FormatConfig,
): Promise<DeckCopyLimit> {
  return (await engine().query("maxDeckCopies", name, formatConfig)) as DeckCopyLimit;
}

/**
 * Query the engine for the sideboard policy of a resolved `FormatConfig`. The
 * engine is the single authority for these rules — the frontend never hardcodes
 * 15 or any other cap. Pass the registry's `default_config`, not a bare format
 * string: only the config carries a custom format's declared policy.
 */
export async function sideboardPolicyForFormat(
  formatConfig: FormatConfig,
): Promise<SideboardPolicy> {
  return (await engine().query("sideboardPolicyForFormat", formatConfig)) as SideboardPolicy;
}

/**
 * Horde Magic pregame seating for `formatConfig` under the AI-seat layout
 * `isAi` (entry i is true iff seat i is AI-piloted); null for non-Horde
 * formats. The engine owns the roster and anchor rule.
 */
export async function hordeSeatingForFormat(
  formatConfig: FormatConfig,
  isAi: readonly boolean[],
): Promise<HordeSeating | null> {
  return (await engine().query("hordeSeatingForFormat", formatConfig, isAi)) as HordeSeating | null;
}

/**
 * Engine-typed catalog of debug-spawnable token presets. Loaded once on
 * first access; the result is cached for the session because the catalog is
 * static engine data (compiled into the WASM binary via `include_str!`).
 */
export type PredefinedTokenKind =
  | "Treasure"
  | "Food"
  | "Gold"
  | "Clue"
  | "Blood"
  | "Powerstone"
  | "Map"
  | "Lander";

export type TokenCategory =
  | { PredefinedArtifact: { kind: PredefinedTokenKind } }
  | "Creature"
  | "Aura"
  | "Equipment"
  | "Vehicle"
  | "Enchantment"
  | "Land"
  | "Planeswalker"
  | "Artifact";

export type PresetFidelity = "Full" | "PartialMissingAbilities";

export interface TokenPreset {
  id: string;
  category: TokenCategory;
  fidelity: PresetFidelity;
  pt_provenance?: TokenPtProvenance;
  body: TokenCharacteristics;
  source_card_names?: string[];
  source_card_refs?: Array<{
    card_name: string;
    face_name?: string | null;
    scryfall_oracle_id?: string | null;
    scryfall_id?: string | null;
  }>;
  token_image_ref?: TokenImageRef | null;
  set_code?: string;
  set_name?: string;
  collector_number?: string | null;
  released_at?: string | null;
  type_line?: string;
  rules_text?: string | null;
}

let tokenPresetsCache: TokenPreset[] | null = null;

export async function listTokenPresets(): Promise<TokenPreset[]> {
  if (tokenPresetsCache !== null) return tokenPresetsCache;
  tokenPresetsCache = (await engine().query("listTokenPresets")) as TokenPreset[];
  return tokenPresetsCache;
}
