import type { GameFormat } from "../adapter/types";
import { ACTIVE_DECK_KEY, STORAGE_KEY_PREFIX } from "../constants/storage";
import type { PremadeDeck } from "./siteClient";
import { parseDeckFile } from "./deckParser";
import { captureParsedLaunchDeck, type LaunchDeckSnapshot } from "./deckSubmission";

/** Site catalog ids that the upstream game engine can actually launch. */
export const ONLINE_FORMAT_BY_SITE_ID: Record<string, GameFormat> = {
  standard: "Standard",
  pioneer: "Pioneer",
  modern: "Modern",
  legacy: "Legacy",
  vintage: "Vintage",
  pauper: "Pauper",
  premodern: "Premodern",
  "pre-modern": "Premodern",
  historic: "Historic",
  timeless: "Timeless",
};

export function onlineGameFormat(siteFormatId: string): GameFormat | null {
  return ONLINE_FORMAT_BY_SITE_ID[siteFormatId] ?? null;
}

/**
 * Practice vs AI is available for every ready format. Heirloom has no
 * built-in engine format yet, so its practice game uses Legacy rules until
 * the engine enforces the price cap; the UI states that explicitly.
 */
export function practiceGameFormat(siteFormatId: string): GameFormat {
  return onlineGameFormat(siteFormatId) ?? "Legacy";
}

export function loanerDeckText(deck: PremadeDeck): string {
  const main = deck.main.map((entry) => `${entry.count} ${entry.name}`);
  const side = (deck.sideboard ?? []).map((entry) => `${entry.count} ${entry.name}`);
  return side.length > 0 ? `${main.join("\n")}\n\nSideboard\n${side.join("\n")}\n` : `${main.join("\n")}\n`;
}

export function parseLoanerDeck(deck: PremadeDeck) {
  return parseDeckFile(loanerDeckText(deck));
}

/** Save a loaner as the active saved deck so MultiplayerPage's host/guest
 * handoff can load it without opening the deck builder. */
export function saveLoanerAsActiveDeck(deck: PremadeDeck): string {
  const name = `Loaner — ${deck.name}`;
  const parsed = parseLoanerDeck(deck);
  localStorage.setItem(STORAGE_KEY_PREFIX + name, JSON.stringify(parsed));
  localStorage.setItem(ACTIVE_DECK_KEY, name);
  return name;
}

export function loanerAiLaunch(deck: PremadeDeck, practiceFormat: GameFormat): {
  formatConfigKey: GameFormat;
  query: string;
  launchDeck: LaunchDeckSnapshot;
} {
  return {
    formatConfigKey: practiceFormat,
    query: `difficulty=Easy&format=${encodeURIComponent(practiceFormat)}&players=2&match=bo1&source=playpage`,
    launchDeck: captureParsedLaunchDeck(parseLoanerDeck(deck)),
  };
}
