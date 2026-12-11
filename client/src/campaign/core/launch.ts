import { BASIC_LAND_NAMES, DECK_FORMAT_RULES } from "../config/campaignConfig";
import type { SelectableAiDifficulty } from "../../constants/ai";
import type { ParsedDeck } from "../../services/deckParser";
import type { CardCatalog, CampaignDeck } from "./deck";
import type { EnemyDeck } from "./enemyDeck";

/**
 * Everything the game needs to start a quick match, as plain JSON so it can
 * ride in the saved-game pointer and survive a page reload. Card lists hold one
 * name per copy (the shape the engine's deck submission expects).
 */
export interface CampaignLaunch {
  saveId: string;
  /** Game id; equals the id of the campaign's match in progress. */
  matchId: string;
  difficulty: SelectableAiDifficulty;
  playerMain: string[];
  opponentMain: string[];
  /** A tournament match: its result goes back to the tournament screen. */
  tournament?: true;
  /** A training match: it is never written to the save, so it pays nothing and counts for nothing. */
  training?: true;
}

/** One name per copy for a `key → copies` map; keys missing from the catalog are skipped. */
function expandByName(copies: Readonly<Record<string, number>>, catalog: CardCatalog): string[] {
  return Object.entries(copies).flatMap(([key, count]) => {
    const card = catalog[key];
    return card ? Array<string>(count).fill(card.name) : [];
  });
}

const basicsList = (basics: Readonly<Record<string, number>>): string[] =>
  BASIC_LAND_NAMES.flatMap((name) => Array<string>(basics[name] ?? 0).fill(name));

/** Builds the launch payload from the player's deck and the drawn enemy. */
export function buildCampaignLaunch(input: {
  saveId: string;
  matchId: string;
  difficulty: SelectableAiDifficulty;
  deck: CampaignDeck;
  enemy: EnemyDeck;
  catalog: CardCatalog;
}): CampaignLaunch {
  const { deck, enemy, catalog } = input;
  return {
    saveId: input.saveId,
    matchId: input.matchId,
    difficulty: input.difficulty,
    playerMain: [...expandByName(deck.main, catalog), ...basicsList(deck.basics)],
    opponentMain: [...enemy.cards.map((card) => card.name), ...basicsList(enemy.basics)],
  };
}

/** Whether a launch payload is complete enough to start a game (guards a stale or hand-edited pointer). */
export function isPlayableLaunch(launch: CampaignLaunch | undefined): launch is CampaignLaunch {
  // The largest deck of any format, doubled: a guard against a hand-edited pointer, not a rule.
  const size = Math.max(...Object.values(DECK_FORMAT_RULES).map((rules) => rules.deckSize));
  return !!launch && launch.playerMain.length >= 1 && launch.opponentMain.length >= 1 && launch.playerMain.length <= size * 2;
}

/** A card-name-per-copy list as the app's `ParsedDeck` (names with counts, no sideboard). */
export function launchDeckToParsed(names: readonly string[]): ParsedDeck {
  const counts = new Map<string, number>();
  for (const name of names) counts.set(name, (counts.get(name) ?? 0) + 1);
  return { main: [...counts].map(([name, count]) => ({ name, count })), sideboard: [] };
}
