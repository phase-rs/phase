import type { MatchType } from "../../adapter/types";
import type { DeckCompatibilityResult } from "../../services/deckCompatibility";
import type { ParsedDeck } from "../../services/deckParser";

interface Options {
  selectedMatchType?: MatchType | null;
  onResult?: (name: string, result: DeckCompatibilityResult) => void;
}

/**
 * Stand-ins for `services/deckCompatibility` that apply the engine's best-of-three sideboard
 * rule (`deck_validation.rs::evaluate_deck_compatibility_summary`) and accept everything else.
 */
export async function evaluateDeckCompatibility(
  deck: ParsedDeck,
  { selectedMatchType }: Options = {},
): Promise<DeckCompatibilityResult> {
  const bo3Ready = deck.sideboard.length > 0 && !deck.commander?.length;
  return {
    standard: { compatible: false, reasons: [] },
    commander: { compatible: false, reasons: [] },
    bo3_ready: bo3Ready,
    unknown_cards: [],
    selected_format_compatible: selectedMatchType !== "Bo3" || bo3Ready,
    selected_format_reasons: [],
    color_identity: [],
    color_distribution: [],
    coverage: { total_unique: 1, supported_unique: 1, unsupported_cards: [] },
  };
}

/** Reports each deck through `onResult` too, as the real one does; the deck grid relies on it. */
export async function evaluateDeckCompatibilityBatch(
  decks: Array<{ name: string; deck: ParsedDeck }>,
  options: Options = {},
): Promise<Record<string, DeckCompatibilityResult>> {
  const results: Record<string, DeckCompatibilityResult> = {};
  for (const { name, deck } of decks) {
    results[name] = await evaluateDeckCompatibility(deck, options);
    options.onResult?.(name, results[name]);
  }
  return results;
}
