import type { FormatConfig, UniversesBeyondPolicy } from "../adapter/types";

/**
 * Issue #12701 follow-up: the host-chosen Universes Beyond policy for a room
 * game, expressed as a pure copy so callers can compose it over any base
 * config without mutating it. `banned` = decks holding a Universes Beyond card
 * are rejected by the engine gate (AI and PvP alike). Private rooms and bot
 * games keep this choice; public matchmaking does not split on it.
 */
export function withUniversesBeyondPolicy(
  config: FormatConfig,
  banned: boolean,
): FormatConfig {
  return { ...config, universes_beyond: banned ? "banned" : "allowed" };
}

/** The policy a config asks for; absent (older configs) means "allowed". */
export function universesBeyondPolicyOf(
  config: FormatConfig | null | undefined,
): UniversesBeyondPolicy {
  return config?.universes_beyond === "banned" ? "banned" : "allowed";
}

/** Values from data/universes-beyond-overrides.json; used when the API list
 * is unreachable so mixed-product crossover cards still count. */
const FALLBACK_UB_CARDS = [
  "Lara Croft, Tomb Raider",
  "Aloy, Savior of Meridian",
  "Deadpool, Trading Card",
];

let cachedUbNames: Set<string> | null = null;
let ubNamesRequest: Promise<Set<string>> | null = null;

function normalizeCardName(name: string): string {
  return name.trim().toLowerCase();
}

/** Load the generated UB card list once (MTGJSON flag + overrides). */
export async function loadUniversesBeyondCards(): Promise<Set<string>> {
  if (cachedUbNames) return cachedUbNames;
  if (!ubNamesRequest) {
    ubNamesRequest = (async () => {
      try {
        const base = (import.meta.env.VITE_SITE_API_URL ?? "").replace(/\/$/, "");
        const response = await fetch(`${base}/api/universes-beyond`);
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        const body = (await response.json()) as { cards?: unknown };
        if (!Array.isArray(body.cards)) throw new Error("invalid UB list");
        const names = new Set<string>(
          body.cards
            .filter((name): name is string => typeof name === "string")
            .map(normalizeCardName),
        );
        for (const name of FALLBACK_UB_CARDS) names.add(normalizeCardName(name));
        cachedUbNames = names;
        return names;
      } catch {
        const names = new Set(FALLBACK_UB_CARDS.map(normalizeCardName));
        cachedUbNames = names;
        return names;
      }
    })();
  }
  return ubNamesRequest;
}

/** Reset the cache between tests. */
export function resetUniversesBeyondCacheForTests(): void {
  cachedUbNames = null;
  ubNamesRequest = null;
}

export interface DeckWithCards {
  main?: Array<{ name: string }>;
  sideboard?: Array<{ name: string }>;
}

/** Whether a deck contains a card from the generated UB list or overrides. */
export function deckHasUniversesBeyond(
  deck: DeckWithCards | null | undefined,
  ubNames: Set<string>,
): boolean {
  if (!deck) return false;
  const entries = [...(deck.main ?? []), ...(deck.sideboard ?? [])];
  return entries.some((entry) => ubNames.has(normalizeCardName(entry.name)));
}
