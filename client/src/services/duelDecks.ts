import { isDuelDeck, type DeckEntry, type DeckMap } from "../hooks/useDecks";

/** One half of a Duel Decks product, with the id the precon catalog keys it by. */
export interface DuelDeckHalf {
  deckId: string;
  deck: DeckEntry;
}

/** A Duel Decks product: two decks sold together to be played against each other. */
export interface DuelDeckMatchup {
  /** Set code both halves share. */
  code: string;
  releaseDate?: string;
  halves: readonly [DuelDeckHalf, DuelDeckHalf];
}

function listKey(deck: DeckEntry): string {
  return JSON.stringify(deck.mainBoard.map((card) => [card.name, card.count]).sort());
}

/**
 * Pair the catalog's Duel Decks into the products they were sold as, newest first.
 *
 * MTGJSON publishes each half as its own deck and links the two only by set code.
 * It also lists a foreign-language printing beside the English one ("Jace" and
 * "Jace Japanese" in DD2), so halves with the same card list count once, under the
 * name that sorts first: the printing suffix makes the other name longer. A code
 * that still does not hold exactly two decks is not a matchup, and is left out
 * rather than paired by guesswork.
 */
export function duelDeckMatchups(decks: DeckMap): DuelDeckMatchup[] {
  const byCode = new Map<string, Map<string, DuelDeckHalf>>();
  const entries = Object.entries(decks)
    .filter(([, deck]) => isDuelDeck(deck))
    .sort(([, a], [, b]) => a.name.localeCompare(b.name));
  for (const [deckId, deck] of entries) {
    const halves = byCode.get(deck.code) ?? new Map<string, DuelDeckHalf>();
    byCode.set(deck.code, halves);
    const key = listKey(deck);
    if (!halves.has(key)) halves.set(key, { deckId, deck });
  }

  return Array.from(byCode, ([code, unique]) => ({ code, halves: Array.from(unique.values()) }))
    .flatMap(({ code, halves: [first, second, ...rest] }) =>
      first && second && rest.length === 0
        ? [{ code, releaseDate: first.deck.releaseDate, halves: [first, second] as const }]
        : [])
    .sort((a, b) =>
      (b.releaseDate ?? "").localeCompare(a.releaseDate ?? "") || a.code.localeCompare(b.code));
}
