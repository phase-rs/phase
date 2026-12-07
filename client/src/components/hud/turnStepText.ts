import { useTranslation } from "react-i18next";

import type { Phase } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getOpponentDisplayName } from "../../stores/multiplayerStore.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { joinSeatNames } from "../../viewmodel/seatList.ts";

export interface TurnStepText {
  /** Localized name of the engine's current step ("Main 1", "Untap", ...). */
  step: string;
  /** The engine's current phase, or `undefined` in the pre-game state. */
  phase: Phase | undefined;
  /** Whose turn it is, worded for this seat count (CR 805.4a/CR 800.4j). */
  turn: string;
  /** Turn-owner tone, as a text colour class. */
  tone: string;
}

/**
 * The one authority for the "step · turn" reading. The desktop slim bar prints
 * the `turn` half over the life total and names `step` on the lit tile (or in
 * its own chip for the steps that have no tile — Untap and the pre-game
 * "opening hands" state).
 *
 * CR 805.4a: whose turn it is comes from the engine's `derived.turn`, so a
 * teammate's shared turn reads as the team's (emerald), and at 3+ seats the
 * label names the player or the team instead of a faceless "Their turn".
 * CR 800.4j: when that view says the turn has no owner (its active player
 * left), the label reads neutral wording instead of naming a departed seat.
 */
export function useTurnStepText(): TurnStepText | null {
  const { t, i18n } = useTranslation("game");
  const gameState = useGameStore((s) => s.gameState);
  const display = useStateDisplay();
  if (!gameState) return null;
  const step = display.turn === "beforeGame"
    ? t("stateDisplay.status.openingHands")
    : t(`phaseShortName.${gameState.phase}`);

  const seatCount = gameState.players.length;
  const teamTurn = display.turnOwner?.type === "Team"
    && display.turnSeats.length > 1;
  const teamName = joinSeatNames(display.turnSeats.map(getOpponentDisplayName), i18n.language);

  const turn = display.turn === "beforeGame"
    ? t("stateDisplay.turn.beforeGame")
    : display.turn === "none"
      ? t("stateDisplay.turn.noOwner")
      : display.turn === "mine"
        ? display.turnIsTeammate
          ? t("stateDisplay.turn.yourTeam")
          : t("stateDisplay.turn.yours")
        : display.spectating || seatCount >= 3
          ? teamTurn
            ? t("stateDisplay.turn.teamNamed", { team: teamName })
            : t("stateDisplay.turn.named", {
                player: getOpponentDisplayName(display.turnSeats[0] ?? display.perspective),
              })
          : t("stateDisplay.turn.theirs");
  const tone = display.turnTone === "neutral"
    ? "text-slate-300"
    : display.turnTone === "emerald" ? "text-emerald-300" : "text-rose-300";

  return {
    step,
    phase: display.turn === "beforeGame" ? undefined : gameState.phase,
    turn,
    tone,
  };
}
