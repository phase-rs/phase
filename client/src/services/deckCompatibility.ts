import type { ChallengeDeck, GameFormat, ManaColor, MatchType } from "../adapter/types";
import { getSharedAdapter } from "../adapter/wasm-adapter";
import { expandParsedDeck, type ExpandedDeck, type ParsedDeck } from "./deckParser";

export interface CompatibilityCheck {
  compatible: boolean;
  reasons: string[];
}

export type ParseCategory = "keyword" | "ability" | "trigger" | "static" | "replacement" | "cost";

export interface ParsedItem {
  category: ParseCategory;
  label: string;
  source_text?: string;
  supported: boolean;
  details?: [string, string][];
  children?: ParsedItem[];
}

/** One engine-authored reason a card is unsupported: a gap-kind handler
 *  label (e.g. "Misparse:wrong_object") plus the printed clause or feature
 *  that produced it, when the engine sends one. Extra engine fields are
 *  ignored. */
export interface GapDetail {
  handler: string;
  source_text?: string;
}

export interface UnsupportedCard {
  name: string;
  gaps: string[];
  copies?: number;
  oracle_text?: string;
  parse_details?: ParsedItem[];
  /** Per-gap detail (handler + clause) from newer engines; older builds omit it. */
  gap_details?: GapDetail[];
  /** Every deck-request spelling that resolves to this card, in engine order
   *  (sorted, byte-exact as requested). Deck rows are matched only through the
   *  engine-provided resolved name and these `entry_names`; older builds that
   *  omit the field match only the resolved name. */
  entry_names?: string[];
}

export interface DeckCoverage {
  total_unique: number;
  supported_unique: number;
  unsupported_cards: UnsupportedCard[];
}

export type DeckColor = "White" | "Blue" | "Black" | "Red" | "Green";

export interface DeckColorDistributionEntry {
  color: DeckColor;
  count: number;
  percentage: number;
  display_percentage: number;
}

export interface DeckCompatibilityResult {
  standard: CompatibilityCheck;
  commander: CompatibilityCheck;
  bo3_ready: boolean;
  unknown_cards: string[];
  selected_format_compatible?: boolean | null;
  selected_format_reasons: string[];
  /** Combined color identity of all cards in the deck, in WUBRG order (e.g. ["W", "U", "R"]). */
  color_identity: string[];
  /**
   * CR 903.4 + CR 903.4b: the commanders' color identity, in WUBRG order, as the engine's
   * commander validators check it: their printed identities plus a color the deck fixes for a
   * pre-game choice (The Prismatic Piper, Clara Oswald). Empty for a deck with no commander.
   */
  commander_color_identity?: ManaColor[];
  /**
   * CR 903.4b: whether a listed commander has a pre-game color choice the
   * starting deck fixes no color for yet. Legal search treats this as
   * unfiltered instead of colorless-only; the validator stays authoritative.
   * Absent from older engines (treated as false).
   */
  commander_has_open_color_choice?: boolean;
  /**
   * CR 903.4b + CR 903.5c: how many pre-game colors Legal search may spend
   * beyond `commander_color_identity`. Absent from older engines (treated as 0,
   * unless the open-choice flag says otherwise).
   */
  commander_search_wildcards?: number;
  /**
   * Whether any listed commander has a pre-game color choice at all, open or
   * already fixed by the starting deck. Unlike `commander_search_wildcards`,
   * this stays true for a spent choice, so search treats the reported
   * identity as deck-dependent and never reuses it after the deck changes.
   * Absent from older engines (falls back to the open/wildcards heuristic).
   */
  commander_has_pregame_color_choice?: boolean;
  /** Engine-authored main-deck color distribution in canonical WUBRG order. */
  color_distribution: DeckColorDistributionEntry[];
  /** Engine coverage summary — how many unique cards are fully supported. */
  coverage?: DeckCoverage | null;
  /** Per-format legality: maps format key (e.g. "standard", "modern") to status ("legal", "not_legal", "banned"). */
  format_legality?: Record<string, string>;
}

interface DeckCompatibilityRequest extends ExpandedDeck {
  /** CR 903.13f(3): set codes the draft contained, latched by the draft session. */
  draft_set_codes: string[];
  /**
   * CR 100.2b + CR 702.139b: the draft session's own minimum deck size, which a
   * Cube may configure away from 40. Absent keeps the selected format's minimum.
   */
  min_deck_size?: number | null;
  selected_format?: GameFormat | null;
  selected_match_type?: MatchType | null;
  selected_challenge_deck?: ChallengeDeck | null;
  player_count?: number;
  summary_only?: boolean;
}

interface EvaluateOptions {
  selectedFormat?: GameFormat | null;
  draftSetCodes?: readonly string[];
  /** The draft session's resolved minimum deck size (engine-published `min_deck_size`). */
  minDeckSize?: number | null;
  selectedMatchType?: MatchType | null;
  /**
   * The Horde challenge deck to validate survivor requirements against, with
   * or without a format tag. The AI-survivor catalog passes this alone (no
   * selected format): the engine answers the picked challenge's survivor
   * verdict (Commander shape for EDH hordes, unrestricted for
   * constructed-block hordes).
   */
  selectedChallengeDeck?: ChallengeDeck | null;
  summaryOnly?: boolean;
  onResult?: (name: string, result: DeckCompatibilityResult) => void;
  onStatus?: (status: "starting-worker" | "loading-card-database" | "checking-deck", name?: string) => void;
  playerCount?: number;
}

/** Plain-text one-liner for tooltips: joins engine-authored gap strings
 *  verbatim — no game logic. Uses gap_details (clause + handler) when the
 *  engine sent it, falling back to the plain handler labels in `gaps`. */
export function describeUnsupportedGaps(card: UnsupportedCard): string {
  if (card.gap_details && card.gap_details.length > 0) {
    return card.gap_details
      .map((gap) => (gap.source_text ? `${gap.source_text} [${gap.handler}]` : `[${gap.handler}]`))
      .join("; ");
  }
  return card.gaps.join(", ");
}

const fullCompatibilityCache = new Map<string, DeckCompatibilityResult>();
const summaryCompatibilityCache = new Map<string, DeckCompatibilityResult>();
const fullCompatibilityInflight = new Map<string, Promise<DeckCompatibilityResult>>();
const summaryCompatibilityInflight = new Map<string, Promise<DeckCompatibilityResult>>();

function buildRequest(deck: ParsedDeck, options: EvaluateOptions): DeckCompatibilityRequest {
  return {
    ...expandParsedDeck(deck),
    selected_format: options.selectedFormat ?? null,
    selected_match_type: options.selectedMatchType ?? null,
    selected_challenge_deck: options.selectedChallengeDeck ?? null,
    player_count: options.playerCount ?? 2,
    summary_only: options.summaryOnly ?? false,
    draft_set_codes: [...(options.draftSetCodes ?? [])],
    min_deck_size: options.minDeckSize ?? null,
  };
}

function compatibilityCacheKey(request: DeckCompatibilityRequest): string {
  return JSON.stringify({
    main_deck: request.main_deck,
    sideboard: request.sideboard,
    commander: request.commander,
    planar_deck: request.planar_deck,
    scheme_deck: request.scheme_deck,
    attraction_deck: request.attraction_deck,
    contraption_deck: request.contraption_deck,
    sticker_sheets: request.sticker_sheets,
    signature_spell: request.signature_spell,
    companion: request.companion,
    selected_format: request.selected_format ?? null,
    selected_match_type: request.selected_match_type ?? null,
    selected_challenge_deck: request.selected_challenge_deck ?? null,
    player_count: request.player_count ?? 2,
    // Every request field the engine READS has to be named in
    // compatibilityCacheKey, because this module's four cache/inflight maps are
    // keyed only by what this function names: a field buildRequest sends but
    // this key omits would let two requests the engine answers differently
    // share one cached verdict. `summary_only` is the one deliberate exclusion
    // among fields the engine reads. Both halves are exercised by the two
    // cache rows in client/src/services/__tests__/deckCompatibility.test.ts;
    // run `cd client && npx vitest run --coverage.enabled=false
    // src/services/__tests__/deckCompatibility.test.ts`.
    draft_set_codes: request.draft_set_codes,
    min_deck_size: request.min_deck_size ?? null,
  });
}

export async function evaluateDeckCompatibility(
  deck: ParsedDeck,
  options: EvaluateOptions = {},
): Promise<DeckCompatibilityResult> {
  const request = buildRequest(deck, options);
  const cacheKey = compatibilityCacheKey(request);
  if (request.summary_only) {
    const cached = fullCompatibilityCache.get(cacheKey) ?? summaryCompatibilityCache.get(cacheKey);
    if (cached) {
      return cached;
    }
  } else {
    const cached = fullCompatibilityCache.get(cacheKey);
    if (cached) {
      return cached;
    }
  }

  const inflightMap = request.summary_only ? summaryCompatibilityInflight : fullCompatibilityInflight;
  const existingInflight = request.summary_only
    ? (fullCompatibilityInflight.get(cacheKey) ?? summaryCompatibilityInflight.get(cacheKey))
    : fullCompatibilityInflight.get(cacheKey);
  if (existingInflight) return existingInflight;

  const promise = evaluateDeckCompatibilityUncached(request, options).then((result) => {
    if (request.summary_only) {
      summaryCompatibilityCache.set(cacheKey, result);
    } else {
      fullCompatibilityCache.set(cacheKey, result);
      summaryCompatibilityCache.set(cacheKey, result);
    }
    return result;
  }).finally(() => {
    inflightMap.delete(cacheKey);
  });
  inflightMap.set(cacheKey, promise);
  return promise;
}

/**
 * The engine's enforcing deck/format gate (`evaluate_deck_format_gate`): the same
 * `validate_deck_for_format` that game creation runs, so a verdict here agrees with launch.
 * UI legality hints keep using `evaluateDeckCompatibility`.
 */
export async function evaluateDeckFormatGate(
  deck: ParsedDeck,
  options: Pick<EvaluateOptions, "selectedFormat" | "selectedMatchType" | "playerCount">,
): Promise<CompatibilityCheck> {
  return await getSharedAdapter().evaluateDeckFormatGate(buildRequest(deck, options)) as CompatibilityCheck;
}

async function evaluateDeckCompatibilityUncached(
  request: DeckCompatibilityRequest,
  options: EvaluateOptions,
): Promise<DeckCompatibilityResult> {
  // Route through the single shared engine worker (the same instance used for
  // gameplay and bracket estimation) instead of a dedicated compat worker —
  // one card-DB copy, no OOM peak, instant once warmed on the menu. Compat is
  // a stateless CARD_DB read, so it shares the worker safely.
  const adapter = getSharedAdapter();
  if (!adapter.cardDbLoaded) {
    options.onStatus?.("loading-card-database");
  }
  options.onStatus?.("checking-deck");
  return await adapter.checkDeckCompatibility(request) as DeckCompatibilityResult;
}

export async function evaluateDeckCompatibilityBatch(
  decks: Array<{ name: string; deck: ParsedDeck }>,
  options: EvaluateOptions = {},
): Promise<Record<string, DeckCompatibilityResult>> {
  const results: Record<string, DeckCompatibilityResult> = {};
  for (const { name, deck } of decks) {
    const result = await evaluateDeckCompatibility(deck, {
      ...options,
      onStatus: (status) => options.onStatus?.(status, name),
    });
    results[name] = result;
    options.onResult?.(name, result);
  }

  return results;
}
