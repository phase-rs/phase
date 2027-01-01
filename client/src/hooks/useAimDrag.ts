import { useCallback, useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { movedPastPanStart } from "../game/cardGesture/release.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { newCardGestureHoldOwner, useUiStore } from "../stores/uiStore.ts";

export interface AimPoint { readonly x: number; readonly y: number }
export interface AimLine { readonly from: AimPoint; readonly to: AimPoint; readonly valid: boolean }

/** False/null refuses; any other value is the target a release drops on. */
export type AimAcceptValue = boolean | number | string | null;

interface AimOptions {
  readonly enabled: boolean;
  readonly identity: unknown;
  readonly accepts: (point: AimPoint) => AimAcceptValue;
  readonly drop: (point: AimPoint, target: AimAcceptValue) => void | Promise<void>;
  /** Extra liveness condition read with the rest of the gesture's checks. */
  readonly live?: () => boolean;
  /** Called exactly once as any started gesture ends, however it ends. */
  readonly onEnd?: () => void;
  /** A window `lostpointercapture` for the gesture's pointer cancels it. */
  readonly onLostCapture?: "cancel";
  /** A release drops only when `accepts` at release equals the last shown value. */
  readonly releaseOn?: "shown";
}

/** Whether `accepts` took the point: only `false` and `null` refuse. */
const accepted = (value: AimAcceptValue) => value !== false && value !== null;

/** An arrow gesture, not a moving card. The drop uses pointerup, not the last sample. */
export function useAimDrag(options: AimOptions) {
  const latest = useRef(options);
  latest.current = options;
  const [line, setLine] = useState<AimLine | null>(null);
  const cancelRef = useRef<(() => void) | null>(null);
  const heldOwners = useRef(new Set<string>());

  const startGesture = useCallback((
    from: AimPoint,
    pointerId: number,
    initialPointer: AimPoint,
    scroll: HTMLElement | null,
    alreadyPast: boolean,
    source: Element | null = null,
  ): boolean => {
    const identity = latest.current.identity;
    const { gameSessionGeneration, waitingFor, viewerInteraction } = useGameStore.getState();
    let owner: string | null = null;
    let pointer = initialPointer;
    let scrollFrame: number | null = null;
    let shown: AimAcceptValue = null;
    let ended = false;
    const sameAsShown = latest.current.releaseOn === "shown";
    const endsOnLostCapture = latest.current.onLostCapture === "cancel";
    const onEnd = latest.current.onEnd;

    const fresh = () => {
      const game = useGameStore.getState();
      return latest.current.enabled && latest.current.identity === identity
        && game.gameSessionGeneration === gameSessionGeneration
        // A begun arrow's caller judges the decision itself, in `live`: equal re-issues keep it.
        && (alreadyPast || (game.waitingFor === waitingFor && game.viewerInteraction === viewerInteraction))
        && game.pendingUndoId === null
        && !useUiStore.getState().boardChoiceLayerActive && !document.hidden
        && (latest.current.live?.() ?? true);
    };
    if (!fresh()) return false;
    cancelRef.current?.();
    if (!fresh()) return false;

    let claimed: string | null = null;
    const release = () => {
      if (owner !== null && heldOwners.current.delete(owner)) {
        useUiStore.getState().releaseCardGestureHold(owner);
      }
    };
    // While a shown release holds the line valid, ask once a frame what is under the still pointer: the line greys as
    // soon as that changes. Only a move takes another target.
    let check: number | null = null;
    const recheck = () => {
      check = null;
      // A move since the frame was planned may have greyed the line.
      if (!accepted(shown)) return;
      if (latest.current.accepts(pointer) === shown) watch();
      else { shown = null; setLine({ from, to: pointer, valid: false }); }
    };
    const watch = () => { if (sameAsShown && check === null && accepted(shown)) check = requestAnimationFrame(recheck); };
    const detach = () => {
      if (check !== null) cancelAnimationFrame(check);
      if (scrollFrame !== null) cancelAnimationFrame(scrollFrame);
      window.removeEventListener("pointermove", move, true);
      window.removeEventListener("pointerup", up, true);
      window.removeEventListener("pointercancel", pointerCancel, true);
      window.removeEventListener("pointerdown", secondPointer, true);
      window.removeEventListener("blur", cancel);
      window.removeEventListener("scroll", scrolled, true);
      if (endsOnLostCapture) window.removeEventListener("lostpointercapture", lostCapture, true);
      if (claimed === null) window.removeEventListener("keydown", key, true);
      document.removeEventListener("visibilitychange", visibility);
      unsubscribeGame();
      unsubscribeUi();
      cancelRef.current = null;
      setLine(null);
      if (!ended) {
        ended = true;
        onEnd?.();
      }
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
        if (scroll.scrollTop !== previous) {
          shown = latest.current.accepts(pointer);
          setLine({ from, to: pointer, valid: accepted(shown) });
        }
      }
      scrollFrame = requestAnimationFrame(scrollAtEdge);
    };
    const moved = (to: AimPoint) => movedPastPanStart({ x: to.x - from.x, y: to.y - from.y });
    // A begun arrow is the mouse's: a finger or pen that reports the same pointer id is another pointer.
    const mine = (e: PointerEvent) => e.pointerId === pointerId && (!alreadyPast || e.pointerType === "mouse");
    const move = (e: PointerEvent) => {
      if (!mine(e)) return;
      // A begun arrow is the primary button's: another button left down does not hold it.
      // A begun arrow does not ask `fresh` here: each store change already does, and so does the release.
      if (alreadyPast ? !(e.buttons & 1) : !fresh()) { cancel(); return; }
      // Another button going down or up is a move without movement: it must not show a card that slid under.
      if (sameAsShown && e.clientX === pointer.x && e.clientY === pointer.y) return;
      pointer = { x: e.clientX, y: e.clientY };
      if (owner === null) {
        if (!moved(pointer)) return;
        owner = newCardGestureHoldOwner();
        heldOwners.current.add(owner);
        useUiStore.getState().acquireCardGestureHold(owner, { hidesPreview: true });
        if (scroll) scrollFrame = requestAnimationFrame(scrollAtEdge);
      }
      if (e.cancelable) e.preventDefault();
      shown = latest.current.accepts(pointer);
      setLine({ from, to: pointer, valid: accepted(shown) });
      watch();
    };
    const up = (e: PointerEvent) => {
      if (!mine(e)) return;
      if (alreadyPast && e.button !== 0) { cancel(); return; }
      const to = { x: e.clientX, y: e.clientY };
      const crossed = owner !== null && (alreadyPast || moved(to));
      const value = crossed && fresh() ? latest.current.accepts(to) : null;
      // The attacker under the pointer counts, painted or not: `shown` is the last sample, not the last frame drawn.
      const submit = crossed && accepted(value) && (!sameAsShown || value === shown);
      detach();
      if (!submit) { release(); return; }
      try {
        void Promise.resolve(latest.current.drop(to, value)).then(release, release);
      } catch { release(); }
    };
    const pointerCancel = (e: PointerEvent) => { if (mine(e)) cancel(); };
    const secondPointer = (e: PointerEvent) => { if (!mine(e)) cancel(); };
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
        if (e.key !== "Escape") return;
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
    // A begun arrow starts at its card: once what holds the card scrolls, that is somewhere else.
    const scrolled = (e: Event) => { if (source && e.target instanceof Node && e.target.contains(source)) cancel(); };
    const lostCapture = (e: PointerEvent) => { if (mine(e)) cancel(); };
    const unsubscribeGame = useGameStore.subscribe(() => { if (!fresh()) cancel(); });
    const unsubscribeUi = useUiStore.subscribe(() => { if (!fresh()) cancel(); });
    if (alreadyPast) {
      owner = newCardGestureHoldOwner();
      heldOwners.current.add(owner);
      useUiStore.getState().acquireCardGestureHold(owner, { hidesPreview: true });
      if (scroll) scrollFrame = requestAnimationFrame(scrollAtEdge);
      shown = latest.current.accepts(pointer);
      setLine({ from, to: pointer, valid: accepted(shown) });
    }
    cancelRef.current = cancel;
    watch();
    window.addEventListener("pointermove", move, { capture: true, passive: false });
    window.addEventListener("pointerup", up, true);
    window.addEventListener("pointercancel", pointerCancel, true);
    window.addEventListener("pointerdown", secondPointer, true);
    window.addEventListener("blur", cancel);
    window.addEventListener("scroll", scrolled, true);
    if (endsOnLostCapture) window.addEventListener("lostpointercapture", lostCapture, true);
    window.addEventListener("keydown", key, true);
    document.addEventListener("visibilitychange", visibility);
    return true;
  }, []);

  const onPointerDown = useCallback((event: ReactPointerEvent<HTMLElement>) => {
    if (!latest.current.enabled || event.button !== 0 || !event.isPrimary) return;
    // The handle, not the drawer's slide-to-dismiss gesture, owns this press.
    event.stopPropagation();
    cancelRef.current?.();
    const from = { x: event.clientX, y: event.clientY };
    const scroll = event.currentTarget.closest<HTMLElement>("[data-aim-scroll]");
    startGesture(from, event.pointerId, from, scroll, false);
  }, [startGesture]);

  /** Start an arrow already past its threshold: the line is drawn at once and
   *  the card gesture hold is taken now, without stopping propagation. */
  const begin = useCallback((origin: AimPoint, event: PointerEvent, card: Element | null): boolean => {
    const pointer = { x: event.clientX, y: event.clientY };
    return startGesture(origin, event.pointerId, pointer, card?.closest<HTMLElement>("[data-aim-scroll]") ?? null, true, card);
  }, [startGesture]);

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

  return { onPointerDown, begin, line };
}
