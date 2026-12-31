import type { DeckEntry, DeckMap } from "../hooks/useDecks";
import type { SetList } from "../hooks/useSetList";

/** MTGJSON product types sold as two decks meant to be played against each other. */
const DUEL_DECK_TYPES: ReadonlySet<string> = new Set(["Duel Deck", "MTGO Duel Deck"]);

export function isDuelDeck(deck: DeckEntry): boolean {
  return DUEL_DECK_TYPES.has(deck.type);
}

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

/** What precedes the two sides in a Duel Decks set name: "Duel Decks: Elves vs. Goblins". */
const PRODUCT_LINE = /^Duel Decks(?: Anthology)?: /;

/**
 * Name the product each Duel Deck was sold in, foreign-language printings included.
 * "Elves" alone does not say which deck it was built to face, and the set code only does
 * to a player who knows it. The title is the set's own, because the halves' names do not
 * always give it: "Elves vs. Inventors" holds "Woodland Warriors" and "Ingenious
 * Machinists".
 *
 * The title is part of the name a saved copy is found by, so it stays the same in every UI
 * language, and a Duel Deck without one is left out: a copy saved under its plain name would
 * be lost as soon as the title was known.
 */
export function withDuelDeckProducts(decks: DeckMap, sets: SetList | null): DeckMap {
  return Object.fromEntries(
    Object.entries(decks).flatMap(([deckId, deck]) => {
      if (!isDuelDeck(deck)) return [[deckId, deck]];
      const product = sets?.[deck.code]?.name.replace(PRODUCT_LINE, "");
      return product ? [[deckId, { ...deck, product }]] : [];
    }),
  );
}
