import type { NavigateFunction } from "react-router";

import type { BuiltInGameFormat } from "../adapter/types";
import type { AIDifficulty } from "../constants/ai";
import { FORMAT_DEFAULTS } from "../stores/multiplayerStore";
import { AI_DECK_RANDOM, type AiDeckSelection } from "../stores/preferencesStore";
import { launchAiGame } from "./aiGameLaunch";
import { canonicalizeDeckNames } from "./canonicalCardNames";
import { resolveCommander } from "./commanderResolution";
import { evaluateDeckFormatGate } from "./deckCompatibility";
import { detectAndParseDeck, parsedDeckHasCards, totalCards, type ParsedDeck } from "./deckParser";
import type { LaunchDeckSnapshot } from "./deckSubmission";

/**
 * The one import parse chain: detect the list format, canonicalize card names, resolve the
 * commander under the selected format's rules, when one is known.
 */
export async function parseImportedDeck(
  content: string,
  ...format: [selectedFormat?: BuiltInGameFormat]
): Promise<ParsedDeck> {
  return resolveCommander(await canonicalizeDeckNames(detectAndParseDeck(content)), ...format);
}

/**
 * Most cards a launch expands. The engine takes one name per copy, so a short line such as
 * `1000000000 Plains` would hang the tab before the engine could reject it. This bounds that
 * work; deck size rules stay with the engine.
 */
const MAX_LAUNCH_CARDS = 2000;

export type PreparedImportLaunch =
  | { type: "NoCards" }
  | { type: "Ready"; deck: ParsedDeck; format: BuiltInGameFormat };

export interface ImportedDeckLaunch {
  deck: LaunchDeckSnapshot;
  format: BuiltInGameFormat;
  difficulty: AIDifficulty;
  opponent: AiDeckSelection;
}

/**
 * The engine decides legality: its enforcing gate (the check game creation runs) is asked about
 * the primary format for the deck's shape. The client only orders the candidates by that shape.
 */
async function chooseLaunchFormat(deck: ParsedDeck): Promise<BuiltInGameFormat> {
  const [primary, fallback] = deck.commander?.length
    ? (["Commander", "FreeformCommander"] as const)
    : (["Standard", "Freeform"] as const);
  const gate = await evaluateDeckFormatGate(deck, {
    selectedFormat: primary,
    selectedMatchType: "Bo1",
    playerCount: FORMAT_DEFAULTS[primary].min_players,
  });
  return gate.compatible ? primary : fallback;
}

/**
 * Parse an imported list for a launch: `NoCards` when nothing parsed, else the deck and its
 * format. Rejects a list of more than `MAX_LAUNCH_CARDS` cards.
 */
export async function prepareImportedDeckLaunch(
  text: string,
  requestedFormat: BuiltInGameFormat | null,
): Promise<PreparedImportLaunch> {
  const deck = await parseImportedDeck(text, ...(requestedFormat ? [requestedFormat] as const : []));
  if (!parsedDeckHasCards(deck)) return { type: "NoCards" };
  if (totalCards(deck.main) + totalCards(deck.sideboard) > MAX_LAUNCH_CARDS) {
    throw new RangeError(`An imported deck may launch with at most ${MAX_LAUNCH_CARDS} cards.`);
  }
  return { type: "Ready", deck, format: requestedFormat ?? await chooseLaunchFormat(deck) };
}

/**
 * Start a vs-AI game with an imported deck. The opponent seats go only to the new game (its
 * router state and resume pointer), never to the `aiSeats` preferences. No cEDH mapping applies: the
 * launch names its difficulty.
 */
export function launchImportedDeck(
  navigate: NavigateFunction,
  { deck, format, difficulty, opponent }: ImportedDeckLaunch,
): void {
  const formatConfig = FORMAT_DEFAULTS[format];
  const players = formatConfig.min_players;
  const aiSeats = Array.from({ length: players - 1 }, () => ({
    difficulty,
    deckId: opponent === AI_DECK_RANDOM ? null : opponent,
  }));
  launchAiGame(navigate, {
    formatConfig,
    resume: { difficulty, aiSeats },
    query: `difficulty=${difficulty}&format=${format}&players=${players}&match=bo1`,
    launchDeck: deck,
  });
}
