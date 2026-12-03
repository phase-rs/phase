import type { TFunction } from "i18next";

import type { GameState, PlayerId } from "../adapter/types.ts";
import { useAnimationStore } from "../stores/animationStore.ts";
import { useGameStore } from "../stores/gameStore.ts";

/** What a life readout shows: the engine-marked `∞`, or a finite total. */
export type LifeReadout =
  | { magnitude: "Unbounded" }
  | { magnitude: "Finite"; life: number };

/**
 * CR 119.3 + CR 732.2a: the committed snapshot's readout for a seat — the single client authority
 * for whether a life total is `∞`, read from the engine's `derived.life_magnitude`.
 *
 * CR 810.9a: in a shared-life format the seat's life total IS the team's total, which the engine
 * projects on `derived.life_totals`; the client must never sum the per-seat `Player.life` shards
 * itself (they are how the engine stores the shared pool). A seat with no `life_totals` entry does not
 * share life, so its own `Player.life` is already the correct total.
 */
export function lifeReadout(
  gameState: GameState | null | undefined,
  playerId: PlayerId,
): LifeReadout {
  if (gameState?.derived?.life_magnitude?.[String(playerId)] === "Unbounded") {
    return { magnitude: "Unbounded" };
  }
  const sharedTotal = gameState?.derived?.life_totals?.[String(playerId)];
  const life =
    sharedTotal ?? gameState?.players.find((player) => player.id === playerId)?.life ?? 0;
  return { magnitude: "Finite", life };
}

export function formatLifeReadout(readout: LifeReadout): string {
  switch (readout.magnitude) {
    case "Unbounded":
      return "∞";
    case "Finite":
      return String(readout.life);
  }
}

export function lifeReadoutTitle(
  t: TFunction<"game">,
  readout: LifeReadout,
): string | undefined {
  return readout.magnitude === "Unbounded"
    ? t("badges.unboundedTooltip", { resource: t("badges.unboundedLife") })
    : undefined;
}

export function lifeTierClass(readout: LifeReadout): string {
  if (readout.magnitude === "Unbounded" || readout.life >= 10) return "text-green-400";
  return readout.life >= 5 ? "text-yellow-400" : "text-red-400";
}

/**
 * The life readout to render for a player right now.
 *
 * The committed snapshot remains the authority: a finite readout only substitutes an
 * engine-reported total from a hit that has already landed on screen but whose snapshot has not
 * been committed yet, which is the whole animation window of a multi-hit combat. Every life
 * readout goes through here so they all tick on the same beat.
 */
export function useDisplayedLife(playerId: PlayerId): LifeReadout {
  const gameState = useGameStore((state) => state.gameState);
  const displayedLife = useAnimationStore((state) => state.displayedLife);
  const engineCommitEpoch = useGameStore((state) => state.engineCommitEpoch);

  const readout = lifeReadout(gameState, playerId);
  // A landed total is finite, so it never replaces the engine's `∞`.
  if (readout.magnitude === "Unbounded") return readout;

  // Totals recorded before the current snapshot describe an older one; the
  // snapshot itself is then both newer and authoritative.
  if (!displayedLife || displayedLife.epoch !== engineCommitEpoch) return readout;

  const landed = displayedLife.totals.get(playerId);
  return landed === undefined ? readout : { magnitude: "Finite", life: landed };
}
