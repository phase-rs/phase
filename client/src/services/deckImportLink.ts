import type { BuiltInGameFormat } from "../adapter/types";
import { AI_DIFFICULTIES, DEFAULT_AI_DIFFICULTY, type AIDifficulty } from "../constants/ai";
import {
  formatMetadata,
  formatSuppliesDeck,
  isDeckConstructionFormat,
  isPlanechaseFamilyFormat,
} from "../data/formatRegistry";
import { isKnownFormat } from "../stores/multiplayerStore";
import { AI_DECK_RANDOM } from "../stores/preferencesStore";

/** Largest accepted decklist, in UTF-8 bytes. */
export const IMPORT_LINK_MAX_BYTES = 8 * 1024;

/** `Dialog` shows the Import dialog with play buttons; `Immediate` (`start=now`) launches without saving. */
export type ImportLinkConfirmation = "Dialog" | "Immediate";

export interface ImportLinkLaunch {
  difficulty: AIDifficulty;
  format: BuiltInGameFormat | null;
  opponent: typeof AI_DECK_RANDOM;
  confirmation: ImportLinkConfirmation;
}

export interface DeckImportLink {
  text: string;
  launch: ImportLinkLaunch | null;
}

/** Selectable per-seat levels only: the table-wide `CEDH` mode is not a link difficulty. */
function linkDifficulty(value: string | null): AIDifficulty {
  return AI_DIFFICULTIES.find(({ id }) => id === value)?.id ?? DEFAULT_AI_DIFFICULTY;
}

/** A built-in, two-player, deck-construction format the player brings a deck to; anything else is ignored. */
function linkFormat(value: string | null): BuiltInGameFormat | null {
  if (!isKnownFormat(value)) return null;
  const metadata = formatMetadata(value);
  return metadata
    && isDeckConstructionFormat(metadata)
    && !isPlanechaseFamilyFormat(value)
    && !formatSuppliesDeck(value)
    && metadata.default_config.min_players === 2
    ? value
    : null;
}

/**
 * Reads a `/my-decks` import deep link:
 * `#import=<encodeURIComponent list>[&play=ai][&difficulty=X][&format=F][&opponent=random][&start=now]`.
 *
 * The caller passes `location.hash.slice(1)`. Decoding is `URLSearchParams` alone, which never
 * throws on a malformed `%` escape; this function never calls the throwing global URI decoder.
 * Producers must encode the list with `encodeURIComponent`: a raw `+` decodes to a space.
 *
 * Returns `null` when the list is missing, blank, or over `IMPORT_LINK_MAX_BYTES`. Without
 * `play=ai` the link only prefills the Import dialog. `random` is the only `opponent` value, so
 * any other value falls back to the same default.
 */
export function parseDeckImportLink(fragment: string): DeckImportLink | null {
  const params = new URLSearchParams(fragment);
  const text = params.get("import");
  if (text === null || !text.trim() || new TextEncoder().encode(text).length > IMPORT_LINK_MAX_BYTES) {
    return null;
  }
  if (params.get("play") !== "ai") return { text, launch: null };
  return {
    text,
    launch: {
      difficulty: linkDifficulty(params.get("difficulty")),
      format: linkFormat(params.get("format")),
      opponent: AI_DECK_RANDOM,
      confirmation: params.get("start") === "now" ? "Immediate" : "Dialog",
    },
  };
}
