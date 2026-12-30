import {
  clearDeckAutosaveMarker,
  savedDeckUnchanged,
  STORAGE_KEY_PREFIX,
  writeSavedDeckData,
  type SavedDeckSnapshot,
} from "../constants/storage";
import { preconFormat, type DeckEntry } from "../hooks/useDecks";
import type { ParsedDeck } from "./deckParser";
import { isDuelDeck } from "./duelDecks";
import { SavedDeckChangedError, withSavedDeckLibrary } from "./savedDeckTransaction";

/** Prefix of the saved copy made when a precon is picked straight from a deck selector. */
export const PRECON_DECK_PREFIX = "[Pre-built] ";

/** A precon's name, led by its product when it is one half of a pair: "Elves vs. Goblins - Elves". */
export function preconTitle(deck: Pick<DeckEntry, "name" | "product">): string {
  return deck.product ? `${deck.product} - ${deck.name}` : deck.name;
}

/** A precon's title with its set code, the form the deck library and catalog list it under. */
export function preconDisplayName(deck: Pick<DeckEntry, "name" | "product" | "code">): string {
  return `${preconTitle(deck)} (${deck.code})`;
}

/** The library name of the copy made when a precon is picked straight from a deck selector. */
export function preconCopyName(deck: Pick<DeckEntry, "name" | "product" | "code">): string {
  return PRECON_DECK_PREFIX + preconDisplayName(deck);
}

export function preconDeckEntryToParsedDeck(deck: DeckEntry): ParsedDeck {
  return {
    main: deck.mainBoard.map((c) => ({ name: c.name, count: c.count })),
    sideboard: (deck.sideBoard ?? []).map((c) => ({ name: c.name, count: c.count })),
    commander:
      deck.commander && deck.commander.length > 0
        ? deck.commander.map((c) => c.name)
        : undefined,
  };
}

export function preconExists(savedName: string): boolean {
  return localStorage.getItem(STORAGE_KEY_PREFIX + savedName) !== null;
}

/**
 * Whether a name that already exists in the library should be replaced or left as-is.
 * `"keep"` with `expected` given is for a caller that goes on to use the deck under that name:
 * it refuses with `SavedDeckChangedError` unless the name still holds the copy (or no copy)
 * `expected` captured when the player was shown which list they were choosing. With no copy
 * captured, a copy of this same list is accepted too.
 * `"replace"` with `expected` given only replaces if the name still holds the deck `expected`
 * captured at the moment the caller confirmed the overwrite; without it, `"replace"` is
 * unconditional (there was nothing to confirm overwriting).
 */
export type ExistingDeckPolicy =
  | { type: "keep"; expected?: SavedDeckSnapshot }
  | { type: "replace"; expected?: SavedDeckSnapshot };

/**
 * Persist a preconstructed deck under the user's saved-decks namespace so it
 * participates in the normal deck-compatibility / active-deck / tile-render
 * flows without any precon-specific branching downstream. When `onExisting` is
 * `{ type: "keep" }`, a deck already saved under `savedName` is left untouched;
 * with `{ type: "replace", expected }`, it is left untouched (resolving
 * `"kept-existing"`) if it no longer holds the deck `expected` captured.
 */
export function savePreconDeck(
  savedName: string,
  deck: DeckEntry,
  onExisting: ExistingDeckPolicy,
): Promise<"saved" | "kept-existing"> {
  const parsed = preconDeckEntryToParsedDeck(deck);
  // A Commander precon is recognized by its commander; nothing in a Duel Deck's list says
  // what it is played in, and an untagged deck opens in the builder as Standard.
  const format = isDuelDeck(deck) ? preconFormat(deck) : undefined;
  const raw = JSON.stringify({ ...parsed, format });
  return withSavedDeckLibrary((txn) => {
    if (onExisting.type === "keep") {
      const stored = localStorage.getItem(STORAGE_KEY_PREFIX + savedName);
      const { expected } = onExisting;
      // With no copy expected, a copy of this same list is what the player chose: a second
      // click on the same deck finds the one the first click saved.
      if (expected && stored !== expected.raw && !(expected.raw === null && stored === raw)) {
        throw new SavedDeckChangedError(savedName, stored);
      }
      if (stored !== null) return "kept-existing";
    } else if (onExisting.expected && !savedDeckUnchanged(txn, onExisting.expected)) {
      return "kept-existing";
    }
    writeSavedDeckData(txn, savedName, raw);
    clearDeckAutosaveMarker(txn, savedName);
    return "saved";
  });
}
