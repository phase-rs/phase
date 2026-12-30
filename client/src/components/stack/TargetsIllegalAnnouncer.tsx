import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

import type { GameEvent, GameState, ObjectId } from "../../adapter/types.ts";
import { subscribeTargetsIllegalClears } from "../../animation/targetsIllegalCues.ts";
import { useGameStore } from "../../stores/gameStore.ts";

const ANNOUNCEMENT_CLEAR_MS = 5000;

interface AnnouncedLine {
  key: number;
  text: string;
}

const EMPTY_LINES: AnnouncedLine[] = [];

function previousEntryName(objectId: ObjectId, previous: GameState | null): string {
  if (!previous) return "";
  const entry = previous.stack.find((candidate) => candidate.id === objectId);
  if (!entry) return "";
  const details = previous.derived?.stack_entry_details?.[String(entry.id)];
  const ownName = entry.kind.type === "TriggeredAbility"
    ? entry.kind.data.source_name
    : undefined;
  return details?.source_name
    || ownName
    || previous.objects[String(entry.source_id)]?.name
    || "";
}

/**
 * Speaks the engine's AllTargetsIllegal StackResolved outcome for a stack entry
 * that has already left the committed stack. Names are kept from the previous
 * commit, so the announcement can still name the card or ability that fizzled.
 */
export function TargetsIllegalAnnouncer({ children }: { children?: ReactNode }) {
  const { t } = useTranslation("game");
  const [lines, setLines] = useState<AnnouncedLine[]>(EMPTY_LINES);
  const [timers] = useState(() => new Map<number, ReturnType<typeof setTimeout>>());
  const nextKey = useRef(0);
  // A resumed native game delivers one reply both to its caller and as an update.
  const [spoken] = useState(() => new WeakSet<GameEvent>());

  useLayoutEffect(() => {
    const clear = () => {
      if (timers.size === 0) return;
      for (const timer of timers.values()) clearTimeout(timer);
      timers.clear();
      setLines(EMPTY_LINES);
    };

    // Subscribe at the commit, not the render: React can combine several board
    // updates into one render, but the name belongs to this batch's prior board.
    const unsubscribeGame = useGameStore.subscribe((next, previous) => {
      if (next.gameSessionGeneration !== previous.gameSessionGeneration
          || (next.gameState === null && previous.gameState !== null)) {
        clear();
        return;
      }
      const events = next.announcedEvents;
      if (!events?.length || events === previous.announcedEvents) return;

      let created: AnnouncedLine[] | undefined;
      for (const event of events) {
        if (event.type !== "StackResolved" || event.data.outcome !== "AllTargetsIllegal") continue;
        if (spoken.has(event)) continue;
        spoken.add(event);
        const name = previousEntryName(event.data.object_id, previous.gameState);
        const text = name
          ? t("stack.allTargetsIllegalAnnouncement", { name })
          : t("stack.allTargetsIllegal");
        const key = ++nextKey.current;
        (created ??= []).push({ key, text });
        timers.set(key, setTimeout(() => {
          timers.delete(key);
          setLines((current) => current.filter((line) => line.key !== key));
        }, ANNOUNCEMENT_CLEAR_MS));
      }
      if (created) {
        const batch = created;
        setLines((current) => [...current, ...batch]);
      }
    });
    const unsubscribeClears = subscribeTargetsIllegalClears(clear);
    return () => {
      unsubscribeGame();
      unsubscribeClears();
    };
  }, [spoken, t, timers]);

  useLayoutEffect(() => () => {
    for (const timer of timers.values()) clearTimeout(timer);
    timers.clear();
  }, [timers]);

  return (
    // A status region is atomic by default, which would repeat earlier lines.
    <div role="status" aria-live="polite" aria-atomic="false" className="sr-only">
      {lines.map((line) => (
        <span key={line.key} className="block">{line.text}</span>
      ))}
      {children}
    </div>
  );
}
