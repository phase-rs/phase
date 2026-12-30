import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type { GameState, PlayerId } from "../../adapter/types.ts";
import { getPlayerId } from "../../hooks/usePlayerId.ts";
import { isSpectatorModeNow } from "../../hooks/useSpectatorMode.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getPlayerDisplayName } from "../../stores/multiplayerStore.ts";

const ANNOUNCEMENT_CLEAR_MS = 5000;

type Designation = "monarch" | "initiative";
interface Line {
  key: string;
  text: string;
}
const EMPTY_LINES: Record<Designation, Line | null> = { monarch: null, initiative: null };

// During sideboarding the engine numbers the upcoming game, but still shows the old board.
function gameOnBoard(state: GameState): number {
  return (state.game_number ?? 1) - (state.match_phase === "BetweenGames" ? 1 : 0);
}

/** Announces the holders on the same committed board the HUD badges read. */
export function MomentAnnouncer() {
  const { t } = useTranslation("game");
  const [lines, setLines] = useState(EMPTY_LINES);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  useLayoutEffect(() => {
    return useGameStore.subscribe((next, previous) => {
      const { gameState: before } = previous;
      const { gameState: after, gameId, gameSessionGeneration, engineCommitEpoch } = next;
      if (!before || !after || gameId !== previous.gameId
        || gameSessionGeneration !== previous.gameSessionGeneration || gameOnBoard(before) !== gameOnBoard(after)) {
        clearTimeout(timer.current);
        setLines(EMPTY_LINES);
        return;
      }
      if (engineCommitEpoch === previous.engineCommitEpoch) return;

      const monarch = after.monarch ?? null;
      const initiative = after.initiative ?? null;
      const monarchChanged = monarch !== (before.monarch ?? null);
      const initiativeChanged = initiative !== (before.initiative ?? null);
      if (!monarchChanged && !initiativeChanged) return;

      const changedMonarch = monarchChanged ? monarch : null;
      const changedInitiative = initiativeChanged ? initiative : null;
      const ownSeat = (changedMonarch !== null || changedInitiative !== null) && !isSpectatorModeNow()
        ? getPlayerId() : null;
      const makeLine = (designation: Designation, holder: PlayerId): Line => ({
        key: `${designation}:${gameSessionGeneration}:${engineCommitEpoch}`,
        text: holder === ownSeat
          ? t(`badges.${designation}AnnouncementSelf`)
          : t(`badges.${designation}Announcement`, { name: getPlayerDisplayName(holder, undefined, "seat") }),
      });
      const newMonarch = changedMonarch !== null ? makeLine("monarch", changedMonarch) : null;
      const newInitiative = changedInitiative !== null ? makeLine("initiative", changedInitiative) : null;
      setLines((current) => {
        const nextMonarch = monarchChanged ? newMonarch : current.monarch;
        const nextInitiative = initiativeChanged ? newInitiative : current.initiative;
        if (nextMonarch === current.monarch && nextInitiative === current.initiative) return current;
        return { monarch: nextMonarch, initiative: nextInitiative };
      });
      if (newMonarch || newInitiative) {
        clearTimeout(timer.current);
        timer.current = setTimeout(() => setLines(EMPTY_LINES), ANNOUNCEMENT_CLEAR_MS);
      }
    });
  }, [t]);

  useLayoutEffect(() => () => clearTimeout(timer.current), []);

  return (
    <div role="status" aria-live="polite" aria-atomic="false" className="sr-only">
      {lines.monarch && <span key={lines.monarch.key} className="block">{lines.monarch.text}</span>}
      {lines.initiative && <span key={lines.initiative.key} className="block">{lines.initiative.text}</span>}
    </div>
  );
}
