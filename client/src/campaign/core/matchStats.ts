import type { MatchStats } from "./types";

/** The few engine events the campaign reads; structurally a subset of the engine's `GameEvent`. */
export type CampaignGameEvent =
  | { type: "TurnStarted"; data: { player_id: number; turn_number: number } }
  | { type: "SpellCast"; data: { controller: number; cast_mana_value?: number } }
  | { type: "DamageDealt"; data: { target: { Player: number } | { Object: number }; amount: number } }
  | { type: string; data?: unknown };

/** Spells with at least this mana value count as "big" (objectives of Phase 6). */
export const BIG_SPELL_MANA_VALUE = 5;

/**
 * Sums a finished game's events into the campaign's numbers, from the point of
 * view of `localPlayer`. `lifeLost` counts damage dealt to that player (life
 * lost to other effects is not an event the campaign reads yet).
 */
export function collectMatchStats(
  events: readonly CampaignGameEvent[],
  localPlayer: number,
  finalLife: number,
): MatchStats {
  let turns = 0;
  let spellsCast = 0;
  let bigSpellsCast = 0;
  let lifeLost = 0;
  for (const event of events) {
    if (event.type === "TurnStarted") {
      const data = event.data as { turn_number: number };
      turns = Math.max(turns, data.turn_number);
    } else if (event.type === "SpellCast") {
      const data = event.data as { controller: number; cast_mana_value?: number };
      if (data.controller !== localPlayer) continue;
      spellsCast += 1;
      if ((data.cast_mana_value ?? 0) >= BIG_SPELL_MANA_VALUE) bigSpellsCast += 1;
    } else if (event.type === "DamageDealt") {
      const data = event.data as { target: { Player?: number }; amount: number };
      if (data.target.Player === localPlayer) lifeLost += data.amount;
    }
  }
  return { turns, spellsCast, bigSpellsCast, lifeLost, finalLife };
}
