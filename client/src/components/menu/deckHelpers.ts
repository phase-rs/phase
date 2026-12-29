import { loadSavedDeck } from "../../constants/storage";
import type { DeckEntry } from "../../hooks/useDecks";
import { getDeckFeedOrigin, getCachedFeed } from "../../services/feedService";
import { commanderNames, representativeDeckVisual } from "../../services/deckParser";
import type { DeckVisualIdentity, ParsedDeck } from "../../services/deckParser";

/** Color the coverage % badge so a glance tells the user what to expect.
 *  Mirrors the AiOpponentConfig coverage threshold UX. */
export function coverageTone(pct: number): string {
  if (pct >= 100) return "text-emerald-300";
  if (pct >= 90) return "text-lime-300";
  if (pct >= 75) return "text-amber-300";
  return "text-rose-400";
}

export function mainBoardCount(deck: DeckEntry): number {
  return deck.mainBoard.reduce((n, c) => n + c.count, 0);
}

export function loadDeck(deckName: string): ParsedDeck | null {
  return loadSavedDeck(deckName);
}

export function getDeckColorIdentity(deckName: string): string[] | null {
  const feedId = getDeckFeedOrigin(deckName);
  if (feedId) {
    const feed = getCachedFeed(feedId);
    const feedDeck = feed?.decks.find((d) => d.name === deckName);
    if (feedDeck) return feedDeck.colors;
  }
  return null;
}

/** Mana-symbol shards for a resolved deck identity. Empty identities are colorless. */
export function getDeckColorIdentityPips(colors: string[] | null): string[] | null {
  if (colors === null) return null;
  return colors.length > 0 ? colors : ["C"];
}

export function getDeckCardCount(deckName: string): number {
  const deck = loadDeck(deckName);
  if (!deck) return 0;

  const mainCount = deck.main.reduce((sum, entry) => sum + entry.count, 0);
  const commanders = commanderNames(deck.commander);
  const representedInMain = commanders.filter((name) =>
    deck.main.some((entry) => entry.name.toLowerCase() === name.toLowerCase()),
  ).length;
  return mainCount + (commanders.length - representedInMain);
}

export function getRepresentativeDeckVisual(deckName: string): DeckVisualIdentity | null {
  const deck = loadDeck(deckName);
  if (!deck) return null;
  return representativeDeckVisual(deck);
}

export function isBundledDeck(deckName: string): boolean {
  return getDeckFeedOrigin(deckName) !== null;
}
