import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type {
  GameObject,
  ObjectId,
  StackEntry as StackEntryType,
  StackEntryDisplay,
} from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";

const ANNOUNCEMENT_CLEAR_MS = 5000;

interface AnnouncedLine {
  key: number;
  text: string;
}

interface PreviousStackCommit {
  stack?: readonly StackEntryType[];
  details?: Record<string, StackEntryDisplay>;
  objects?: Record<string, GameObject>;
}

const EMPTY_LINES: AnnouncedLine[] = [];

function previousEntryName(objectId: ObjectId, previous: PreviousStackCommit): string {
  const entry = previous.stack?.find((candidate) => candidate.id === objectId);
  if (!entry) return "";
  const details = previous.details?.[String(entry.id)];
  const ownName = entry.kind.type === "TriggeredAbility"
    ? entry.kind.data.source_name
    : undefined;
  return details?.source_name
    || ownName
    || previous.objects?.[String(entry.source_id)]?.name
    || "";
}

/**
 * Speaks the engine's AllTargetsIllegal StackResolved outcome for a stack entry
 * that has already left the committed stack. Names are kept from the previous
 * commit, so the announcement can still name the card or ability that fizzled.
 */
export function TargetsIllegalAnnouncer() {
  const { t } = useTranslation("game");
  const events = useGameStore((s) => s.events);
  const stack = useGameStore((s) => s.gameState?.stack);
  const details = useGameStore((s) => s.gameState?.derived?.stack_entry_details);
  const objects = useGameStore((s) => s.gameState?.objects);
  const generation = useGameStore((s) => s.gameSessionGeneration);

  const [lines, setLines] = useState<AnnouncedLine[]>(EMPTY_LINES);
  const linesRef = useRef<AnnouncedLine[]>(EMPTY_LINES);
  const timers = useRef<Map<number, ReturnType<typeof setTimeout>>>(new Map());
  const nextKey = useRef(0);
  const lastEvents = useRef(events);
  const lastGeneration = useRef(generation);
  const previousCommit = useRef<PreviousStackCommit>({ stack, details, objects });

  const publish = useCallback((next: AnnouncedLine[]) => {
    linesRef.current = next;
    setLines(next);
  }, []);

  const removeLine = useCallback((key: number) => {
    const timer = timers.current.get(key);
    if (timer !== undefined) {
      clearTimeout(timer);
      timers.current.delete(key);
    }
    if (!linesRef.current.some((line) => line.key === key)) return;
    publish(linesRef.current.filter((line) => line.key !== key));
  }, [publish]);

  const announce = useCallback((texts: string[]) => {
    if (texts.length === 0) return;
    const created = texts.map((text) => ({ key: ++nextKey.current, text }));
    publish([...linesRef.current, ...created]);
    for (const line of created) {
      const timer = setTimeout(() => {
        timers.current.delete(line.key);
        removeLine(line.key);
      }, ANNOUNCEMENT_CLEAR_MS);
      timers.current.set(line.key, timer);
    }
  }, [publish, removeLine]);

  const clearAll = useCallback(() => {
    for (const timer of timers.current.values()) clearTimeout(timer);
    timers.current.clear();
    publish(EMPTY_LINES);
  }, [publish]);

  useLayoutEffect(() => {
    if (generation !== lastGeneration.current) {
      lastGeneration.current = generation;
      lastEvents.current = events;
      clearAll();
      return;
    }
    // Mount/StrictMode and re-renders replay the same committed array.
    if (events === lastEvents.current) return;
    lastEvents.current = events;
    if (events.length === 0) return;
    const texts: string[] = [];
    for (const event of events) {
      if (event.type !== "StackResolved" || event.data.outcome !== "AllTargetsIllegal") continue;
      const name = previousEntryName(event.data.object_id, previousCommit.current);
      texts.push(name
        ? t("stack.allTargetsIllegalAnnouncement", { name })
        : t("stack.allTargetsIllegal"));
    }
    announce(texts);
  }, [events, generation, t, announce, clearAll]);

  // Runs after the events effect so that names always come from the previous commit.
  useLayoutEffect(() => {
    previousCommit.current = { stack, details, objects };
  }, [stack, details, objects]);

  useEffect(() => () => {
    for (const timer of timers.current.values()) clearTimeout(timer);
    timers.current.clear();
    linesRef.current = EMPTY_LINES;
  }, []);

  return (
    // A status region is atomic by default, which would repeat earlier lines.
    <div role="status" aria-live="polite" aria-atomic="false" className="sr-only">
      {lines.map((line) => (
        <span key={line.key} className="block">{line.text}</span>
      ))}
    </div>
  );
}
