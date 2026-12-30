import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type { PlayerId } from "../../adapter/types.ts";
import { isMomentEvent, MOMENT_KINDS, MOMENTS, readMoments, type Moment } from "../../animation/momentTable.ts";
import { getPlayerId } from "../../hooks/usePlayerId.ts";
import { isSpectatorModeNow } from "../../hooks/useSpectatorMode.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getPlayerDisplayName } from "../../stores/multiplayerStore.ts";

const ANNOUNCEMENT_CLEAR_MS = 5000;

interface Line {
  key: number;
  moment: Moment;
  slot: PlayerId;
  text: string;
}

const EMPTY_LINES: Line[] = [];

/** Publishes designation news into GamePage's existing polite live region. */
export function MomentAnnouncer() {
  const { t } = useTranslation("game");
  const [lines, setLines] = useState(EMPTY_LINES);
  const nextKey = useRef(0);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  useLayoutEffect(() => {
    const clear = () => {
      clearTimeout(timer.current);
      timer.current = undefined;
      setLines(EMPTY_LINES);
    };
    return useGameStore.subscribe((next, previous) => {
      const { gameState: before } = previous;
      const { gameState: after, announcedEvents, advancedMoments } = next;
      if (!after || next.gameSessionGeneration !== previous.gameSessionGeneration
        || next.gameId !== previous.gameId || next.rewindCount !== previous.rewindCount) {
        clear();
        return;
      }
      if (!before || next.engineCommitEpoch === previous.engineCommitEpoch) return;

      // Even in a combined update, only an eligible event naming the committed new holder is news.
      const events = advancedMoments ?? announcedEvents;
      let published: Line[] | undefined;
      if (events?.length) {
        const ownSeat = isSpectatorModeNow() ? null : getPlayerId();
        for (const moment of MOMENT_KINDS) {
          const spec = MOMENTS[moment];
          const slot = spec.holder(after);
          if (slot === null || slot === spec.holder(before)
            || !events.some((event) => isMomentEvent(event) && event.type === spec.event && event.data.player_id === slot)) continue;
          const text = slot === ownSeat
            ? t(`badges.${moment}AnnouncementSelf`)
            : t(`badges.${moment}Announcement`, { name: getPlayerDisplayName(slot, undefined, "seat") });
          (published ??= []).push({ key: ++nextKey.current, moment, slot, text });
        }
      }
      setLines((current) => {
        if (current.length === 0) return published ?? current;
        // A silent replacement can invalidate present-tense news even with the same holder.
        if (!published && !readMoments(before, next.events === previous.events ? [] : next.events, after)) return EMPTY_LINES;
        const stillCurrent = ({ moment, slot }: Line) =>
          MOMENTS[moment].holder(after) === slot && !published?.some((line) => line.moment === moment);
        if (!published && current.every(stillCurrent)) return current;
        const kept = current.filter(stillCurrent);
        return published ? [...kept, ...published] : kept;
      });
      if (published) {
        clearTimeout(timer.current);
        timer.current = setTimeout(clear, ANNOUNCEMENT_CLEAR_MS);
      }
    });
  }, [t]);

  useLayoutEffect(() => () => clearTimeout(timer.current), []);

  return lines.map(({ key, text }) => <span key={key} className="block">{text}</span>);
}
