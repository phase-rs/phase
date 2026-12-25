import type { FormatConfig, UniversesBeyondPolicy } from "../adapter/types";

/**
 * Issue #12701: the host-chosen Universes Beyond policy for a game, expressed
 * as a pure copy so callers can compose it over any base config without
 * mutating it. `banned` = decks holding a Universes Beyond card are rejected by
 * the engine gate (AI and PvP alike) and the player only matches rooms hosted
 * under the same policy.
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

/**
 * The lobby join gate: a player who turned Universes Beyond off may only join a
 * room whose host also turned it off. A room without a policy (legacy host,
 * missing format config) counts as allowing them. The reverse (a player who
 * allows them joining a banned room) is allowed: the room's rule is stricter
 * and the engine gate enforces it on their deck.
 */
export function roomUniversesBeyondMismatch(
  roomFormatConfig: FormatConfig | null | undefined,
  playerBanned: boolean,
): boolean {
  return playerBanned && universesBeyondPolicyOf(roomFormatConfig) !== "banned";
}
