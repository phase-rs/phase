import { useCallback, useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { movedPastPanStart } from "../game/cardGesture/release.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { newCardGestureHoldOwner, useUiStore } from "../stores/uiStore.ts";
import { gameKeyboardBoundary } from "./gameKeyboardBoundary.ts";

export interface AimPoint { readonly x: number; readonly y: number }
export interface AimLine { readonly from: AimPoint; readonly to: AimPoint; readonly valid: boolean }

interface AimOptions {
  readonly enabled: boolean;
  readonly identity: unknown;
  readonly accepts: (point: AimPoint) => boolean;
  readonly drop: (point: AimPoint) => void | Promise<void>;
}

/** An arrow gesture, not a moving card. The drop uses pointerup, not the last sample. */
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
    const from = { x: event.clientX, y: event.clientY };
    const pointerId = event.pointerId;
    const identity = latest.current.identity;
    const { gameSessionGeneration, waitingFor, viewerInteraction } = useGameStore.getState();
    const scroll = event.currentTarget.closest<HTMLElement>("[data-aim-scroll]");
    let owner: string | null = null;
    let pointer = from;
    let scrollFrame: number | null = null;

    const fresh = () => {
      const game = useGameStore.getState();
      return latest.current.enabled && latest.current.identity === identity
        && game.gameSessionGeneration === gameSessionGeneration && game.waitingFor === waitingFor
        && game.viewerInteraction === viewerInteraction && game.pendingUndoId === null
        && !useUiStore.getState().boardChoiceLayerActive && !document.hidden;
    };
    if (!fresh()) return;

    let claimed: string | null = null;
    const release = () => {
      if (owner !== null && heldOwners.current.delete(owner)) {
        useUiStore.getState().releaseCardGestureHold(owner);
      }
    };
    const detach = () => {
      if (scrollFrame !== null) cancelAnimationFrame(scrollFrame);
      window.removeEventListener("pointermove", move, true);
      window.removeEventListener("pointerup", up, true);
      window.removeEventListener("pointercancel", pointerCancel, true);
      window.removeEventListener("pointerdown", secondPointer, true);
      window.removeEventListener("blur", cancel);
      if (claimed === null) window.removeEventListener("keydown", key, true);
      document.removeEventListener("visibilitychange", visibility);
      unsubscribeGame();
      unsubscribeUi();
      cancelRef.current = null;
      setLine(null);
    };
    const cancel = () => {
      detach();
      release();
    };
    const scrollAtEdge = () => {
      if (!scroll) return;
      const { top, bottom } = scroll.getBoundingClientRect();
      const direction = pointer.y < top + 36 ? -1 : pointer.y > bottom - 36 ? 1 : 0;
      if (direction) {
        const previous = scroll.scrollTop;
        scroll.scrollTop += direction * 8;
        if (scroll.scrollTop !== previous) setLine({ from, to: pointer, valid: latest.current.accepts(pointer) });
      }
      scrollFrame = requestAnimationFrame(scrollAtEdge);
    };
    const moved = (to: AimPoint) => movedPastPanStart({ x: to.x - from.x, y: to.y - from.y });
    const move = (e: PointerEvent) => {
      if (e.pointerId !== pointerId) return;
      if (!fresh()) { cancel(); return; }
      pointer = { x: e.clientX, y: e.clientY };
      if (owner === null) {
        if (!moved(pointer)) return;
        owner = newCardGestureHoldOwner();
        heldOwners.current.add(owner);
        useUiStore.getState().acquireCardGestureHold(owner, { hidesPreview: true });
        if (scroll) scrollFrame = requestAnimationFrame(scrollAtEdge);
      }
      if (e.cancelable) e.preventDefault();
      setLine({ from, to: pointer, valid: latest.current.accepts(pointer) });
    };
    const up = (e: PointerEvent) => {
      if (e.pointerId !== pointerId) return;
      const to = { x: e.clientX, y: e.clientY };
      const submit = owner !== null && moved(to) && fresh() && latest.current.accepts(to);
      detach();
      if (!submit) { release(); return; }
      try {
        void Promise.resolve(latest.current.drop(to)).then(release, release);
      } catch { release(); }
    };
    const pointerCancel = (e: PointerEvent) => { if (e.pointerId === pointerId) cancel(); };
    const secondPointer = (e: PointerEvent) => { if (e.pointerId !== pointerId) cancel(); };
    // The Escape that ends a drag belongs to it until the key comes up. Otherwise its auto-repeats
    // go on to close whatever holds the drag, or reach the game shortcuts. The listener stays where
    // it was installed, so it also runs before that of a menu opened by keyboard during the drag. A
    // fresh press ends the claim too, in case the keyup was lost (the window was left).
    const key = (e: KeyboardEvent) => {
      const code = e.code || e.key;
      if (claimed !== null) {
        if (code !== claimed) return;
        if (!e.repeat) { endClaim(); return; }
      } else {
        if (e.key !== "Escape" || gameKeyboardBoundary(e)) return;
        claimed = code;
        window.addEventListener("keyup", keyUp, true);
        cancel();
      }
      e.preventDefault();
      e.stopImmediatePropagation();
    };
    const keyUp = (e: KeyboardEvent) => { if ((e.code || e.key) === claimed) endClaim(); };
    const endClaim = () => {
      window.removeEventListener("keydown", key, true);
      window.removeEventListener("keyup", keyUp, true);
    };
    const visibility = () => { if (document.hidden) cancel(); };
    const unsubscribeGame = useGameStore.subscribe(() => { if (!fresh()) cancel(); });
    const unsubscribeUi = useUiStore.subscribe(() => { if (!fresh()) cancel(); });
    cancelRef.current = cancel;
    window.addEventListener("pointermove", move, { capture: true, passive: false });
    window.addEventListener("pointerup", up, true);
    window.addEventListener("pointercancel", pointerCancel, true);
    window.addEventListener("pointerdown", secondPointer, true);
    window.addEventListener("blur", cancel);
    window.addEventListener("keydown", key, true);
    document.addEventListener("visibilitychange", visibility);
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
