import { canonicalizeDeckNames } from "./canonicalCardNames";
import { resolveCommander } from "./commanderResolution";
import { detectAndParseDeck, type ParsedDeck } from "./deckParser";

/** The one import parse chain: detect the list format, canonicalize card names, resolve the commander. */
export async function parseImportedDeck(content: string): Promise<ParsedDeck> {
  return resolveCommander(await canonicalizeDeckNames(detectAndParseDeck(content)));
}
