import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

import type { PlayerId } from "../../adapter/types.ts";
import { getPlayerId } from "../../hooks/usePlayerId.ts";
import { isSpectatorModeNow } from "../../hooks/useSpectatorMode.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getPlayerDisplayName } from "../../stores/multiplayerStore.ts";
import { distinctSeatNames } from "../../viewmodel/seatList.ts";
import { fill, slots } from "../modal/choiceSlots.tsx";

type Designation = "monarch" | "initiative";
interface Line {
  key: number;
  lang: string;
  text: ReactNode;
}
const EMPTY_LINES: Record<Designation, Line | null> = { monarch: null, initiative: null };

/** Announces the holders on the same committed board the HUD badges read. */
export function MomentAnnouncer() {
  const { t } = useTranslation("game");
  const [lines, setLines] = useState(EMPTY_LINES);
  const nextKey = useRef(0);
  const lastInGame = useRef<number | undefined>(undefined);

  useLayoutEffect(() => {
    const board = useGameStore.getState().gameState;
    if (board?.match_phase === "InGame") lastInGame.current = board.game_number;
    return useGameStore.subscribe((next, previous) => {
      const { gameState: before } = previous;
      const { gameState: after, gameId, gameSessionGeneration } = next;
      const newSession = !before || !after || gameId !== previous.gameId || gameSessionGeneration !== previous.gameSessionGeneration;
      const game = after?.match_phase === "InGame" ? after.game_number : undefined;
      const newGame = game !== undefined && game !== lastInGame.current;
      if (newSession || game !== undefined) lastInGame.current = game;
      if (newSession || newGame) {
        setLines(EMPTY_LINES);
        return;
      }
      if (before === after) return;

      const monarch = after.monarch ?? null;
      const initiative = after.initiative ?? null;
      const monarchChanged = monarch !== (before.monarch ?? null);
      const initiativeChanged = initiative !== (before.initiative ?? null);
      if (!monarchChanged && !initiativeChanged) return;

      const changedMonarch = monarchChanged ? monarch : null;
      const changedInitiative = initiativeChanged ? initiative : null;
      const ownSeat = (changedMonarch !== null || changedInitiative !== null) && !isSpectatorModeNow()
        ? getPlayerId() : null;
      let table: Map<PlayerId, string> | undefined;
      const makeLine = (designation: Designation, holder: PlayerId): Line => {
        const self = holder === ownSeat;
        const { res, usedLng } = self
          ? t(`badges.${designation}AnnouncementSelf`, { returnDetails: true })
          : t(`badges.${designation}Announcement`, { name: slots.player, returnDetails: true });
        let text: ReactNode = res;
        if (!self) {
          table ??= new Map(after.players.map(({ id }) => [id, getPlayerDisplayName(id, undefined, "seat")]));
          const [name] = distinctSeatNames([holder], table,
            (name, seat) => t("markers.playerAtSeat", { name, seat: seat + 1, lng: usedLng }));
          text = fill(res, name);
        }
        return { key: ++nextKey.current, lang: usedLng, text };
      };
      const newMonarch = changedMonarch !== null ? makeLine("monarch", changedMonarch) : null;
      const newInitiative = changedInitiative !== null ? makeLine("initiative", changedInitiative) : null;
      setLines((current) => {
        const nextMonarch = monarchChanged ? newMonarch : current.monarch;
        const nextInitiative = initiativeChanged ? newInitiative : current.initiative;
        if (nextMonarch === current.monarch && nextInitiative === current.initiative) return current;
        return { monarch: nextMonarch, initiative: nextInitiative };
      });
    });
  }, [t]);

  return (
    <div role="status" aria-live="polite" aria-atomic="false" className="sr-only">
      {lines.monarch && <span key={lines.monarch.key} lang={lines.monarch.lang} className="block">{lines.monarch.text}</span>}
      {lines.initiative && <span key={lines.initiative.key} lang={lines.initiative.lang} className="block">{lines.initiative.text}</span>}
    </div>
  );
}
