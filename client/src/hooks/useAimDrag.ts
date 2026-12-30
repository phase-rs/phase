import { useCallback, useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { startAimGesture, type AimLine, type AimPoint } from "../game/aimGesture.ts";
import { movedPastPanStart } from "../game/cardGesture/release.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { useUiStore } from "../stores/uiStore.ts";

export type { AimLine, AimPoint };

interface AimOptions {
  readonly enabled: boolean;
  readonly identity: unknown;
  readonly accepts: (point: AimPoint) => boolean;
  readonly drop: (point: AimPoint) => void | Promise<void>;
}

/** An aim from a handle that owns its whole press. */
export function useAimDrag(options: AimOptions) {
  const latest = useRef(options);
  latest.current = options;
  const [line, setLine] = useState<AimLine | null>(null);
  const cancelRef = useRef<(() => void) | null>(null);
  const heldOwners = useRef(new Set<string>());

  const onPointerDown = useCallback((event: ReactPointerEvent<HTMLElement>) => {
    if (!latest.current.enabled || event.button !== 0 || !event.isPrimary) return;
    // The handle, not the drawer's slide-to-dismiss gesture, owns this press.
    event.stopPropagation();
    cancelRef.current?.();
    const identity = latest.current.identity;
    const { gameSessionGeneration, waitingFor, viewerInteraction } = useGameStore.getState();
    cancelRef.current = startAimGesture(event, {
      fresh: () => {
        const game = useGameStore.getState();
        return latest.current.enabled && latest.current.identity === identity
          && game.gameSessionGeneration === gameSessionGeneration && game.waitingFor === waitingFor
          && game.viewerInteraction === viewerInteraction;
      },
      starts: movedPastPanStart,
      accepts: (point) => latest.current.accepts(point),
      drop: (point) => latest.current.drop(point),
      show: (next) => {
        setLine(next);
        if (next === null) cancelRef.current = null;
      },
      scroll: event.currentTarget.closest<HTMLElement>("[data-aim-scroll]"),
      holds: heldOwners.current,
    });
  }, []);

  useEffect(() => {
    cancelRef.current?.();
  }, [options.enabled, options.identity]);
  useEffect(() => {
    const owners = heldOwners.current;
    return () => {
      cancelRef.current?.();
      for (const owner of owners) useUiStore.getState().releaseCardGestureHold(owner);
      owners.clear();
    };
  }, []);

  return { onPointerDown, line };
}
