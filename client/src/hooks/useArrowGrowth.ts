import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";

import { useGameStore } from "../stores/gameStore.ts";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { useMediaQuery } from "./useMediaQuery.ts";

export function useArrowMotionScale(): number {
  const reduced = useMediaQuery("(prefers-reduced-motion: reduce)");
  const pace = usePreferencesStore(s => s.animationSpeedMultiplier);
  // Positive multipliers below 1 are faster than normal and must survive;
  // only zero and reduced motion take the no-animation path.
  return reduced || !(pace > 0) ? 0 : pace;
}

/** Growth duration, easing and stagger from the approved mock-up's `drawArrows`. */
export const ARROW_GROW_MS = 320;
export const ARROW_GROW_STAGGER_MS = 90;
export const ARROW_GROW_EASING = "cubic-bezier(.3,.7,.3,1)";

/**
 * How long a key that left the board keeps its "already drawn" memory. An
 * arrow changing anchor (buried creature -> off-screen HUD indicator) is absent
 * for a frame or two while both layers re-measure, so an immediate retirement
 * would replay its growth on every focused-opponent change. A later combat is
 * seconds away, well past this window, and does grow again.
 */
export const ARROW_GROW_RETIRE_MS = 1000;

const EMPTY_GROWING: ReadonlySet<string> = new Set();

/**
 * The session generation whose first commit is still being laid out. Every
 * arrow layer that renders during that commit sees its declarations as state
 * restored with the session and draws them without growth, even when their
 * first geometry only arrives many frames later. A layer that mounts later in
 * the same generation (the stack panel appears with the first spell) finds the
 * window closed and grows what it declares. The window is commit-scoped, not
 * timed: a slow first measurement cannot turn restored arrows into new ones.
 */
let baselineGeneration: number | null = null;
let baselineCommitOpen = false;

function startsGeneration(generation: number): boolean {
  if (baselineGeneration !== generation) {
    baselineGeneration = generation;
    baselineCommitOpen = true;
  }
  return baselineCommitOpen;
}

function endsGenerationFirstCommit(generation: number): void {
  if (baselineGeneration === generation) baselineCommitOpen = false;
}

/**
 * Tracks which arrows are still growing in.
 *
 * `declarations` are the keys the game state declares — every attacker, block
 * and stack target, whether or not an anchor currently draws it. Lifetime
 * follows that list only: hiding an arrow (another opponent focused, the stack
 * collapsed) never retires its declaration, and showing it again is a
 * re-layout, not a new arrow. A declaration that really ends is retired after
 * `ARROW_GROW_RETIRE_MS`, so the same declaration in a later combat grows
 * again while a brief re-measure gap does not.
 *
 * Declarations present in the session generation's first commit are restored
 * state: they are recorded as already drawn before any geometry exists, so a
 * slow first measurement cannot make them grow. Declarations added later grow
 * once, when their path actually mounts. The returned set is empty under
 * reduced motion. Paths carrying `data-arrow-grow="<key>"` are animated by
 * `CombatArrow`'s `growing` prop.
 */
export function useArrowGrowth(
  containerRef: RefObject<SVGSVGElement | null>,
  declarations: readonly string[],
  motionScale: number,
): ReadonlySet<string> {
  const enabled = motionScale > 0;
  const generation = useGameStore((s) => s.gameSessionGeneration);
  const [growing, setGrowing] = useState<ReadonlySet<string>>(EMPTY_GROWING);
  const seenRef = useRef<Set<string>>(new Set());
  const animatedRef = useRef<Set<string>>(new Set());
  const timersRef = useRef<Set<number>>(new Set());
  const running = useRef(new Set<Animation>());
  const retireTimersRef = useRef<Map<string, number>>(new Map());
  const generationRef = useRef(generation);
  const baselinePendingRef = useRef(false);
  const declarationsRef = useRef(declarations);
  declarationsRef.current = declarations;
  const signature = declarations.join("\u0000");

  useLayoutEffect(() => {
    // Shared across every layer in this commit: a layer that mounts with the
    // session sees the window open even if another layer's effect ran first.
    baselinePendingRef.current = startsGeneration(generation);
    if (generationRef.current === generation) return;
    generationRef.current = generation;
    seenRef.current = new Set();
    animatedRef.current = new Set();
    for (const timer of timersRef.current) window.clearTimeout(timer);
    timersRef.current.clear();
    for (const timer of retireTimersRef.current.values()) window.clearTimeout(timer);
    retireTimersRef.current.clear();
    setGrowing((previous) => (previous.size === 0 ? previous : EMPTY_GROWING));
  }, [generation]);

  // The generation's first commit ends with its passive effects; anything a
  // layer declares in a later commit (the first spell after load) is new.
  useEffect(() => {
    endsGenerationFirstCommit(generation);
  }, [generation]);

  useLayoutEffect(() => {
    const currentKeys = declarationsRef.current;
    const present = new Set(currentKeys);

    // A key that is back cancels its retirement: it never left the board, it
    // was only between anchors for a frame.
    for (const key of currentKeys) {
      const timer = retireTimersRef.current.get(key);
      if (timer === undefined) continue;
      window.clearTimeout(timer);
      retireTimersRef.current.delete(key);
    }

    // Retire declarations that ended, after the grace window. A later combat
    // reuses the same key and must grow.
    for (const key of seenRef.current) {
      if (present.has(key) || retireTimersRef.current.has(key)) continue;
      const timer = window.setTimeout(() => {
        retireTimersRef.current.delete(key);
        seenRef.current.delete(key);
        animatedRef.current.delete(key);
      }, ARROW_GROW_RETIRE_MS);
      retireTimersRef.current.set(key, timer);
    }

    // A growth still pending for a declaration that ended belongs to that
    // arrow; leaving it queued would animate a stale key on the next render.
    setGrowing((previous) => {
      let next: Set<string> | null = null;
      for (const key of previous) {
        if (present.has(key)) continue;
        next ??= new Set(previous);
        next.delete(key);
      }
      return next ?? previous;
    });

    const fresh: string[] = [];
    for (const key of currentKeys) {
      if (seenRef.current.has(key)) continue;
      seenRef.current.add(key);
      if (baselinePendingRef.current) continue;
      fresh.push(key);
    }
    baselinePendingRef.current = false;
    if (!enabled || fresh.length === 0) return;

    setGrowing((previous) => {
      const next = new Set(previous);
      for (const key of fresh) next.add(key);
      return next;
    });
  }, [signature, enabled, generation]);

  // Reduced motion switched ON while a growth is still queued (its path has not
  // mounted yet): the animation effect below runs after every commit and would
  // start it whenever the anchor finally appears. Drop the queue — and the
  // timers that belong to it — so the arrow renders complete instead. Keys stay
  // in `seenRef`, so toggling motion back on does not grow an arrow that is
  // already drawn.
  useLayoutEffect(() => {
    const animations = running.current;
    return () => {
      for (const animation of animations) animation.cancel();
      animations.clear();
    };
  }, [enabled, generation]);
  useLayoutEffect(() => {
    if (enabled) return;
    for (const timer of timersRef.current) window.clearTimeout(timer);
    timersRef.current.clear();
    setGrowing((previous) => (previous.size === 0 ? previous : EMPTY_GROWING));
  }, [enabled]);

  // Runs after every commit, not just when `growing` changes: a key may be
  // declared before its path exists (the layer has no anchor yet). It becomes
  // animated when the path mounts, and only then — marking it before querying
  // would consume the one growth it gets. Its growth clock also starts then:
  // a declaration whose anchor is measured late still animates, because the
  // pending growth has no deadline of its own.
  useLayoutEffect(() => {
    const svg = containerRef.current;
    if (!enabled || !svg || growing.size === 0) return;
    const pending: { key: string; paths: NodeListOf<SVGPathElement> }[] = [];
    for (const key of growing) {
      if (animatedRef.current.has(key)) continue;
      const paths = svg.querySelectorAll<SVGPathElement>(`[data-arrow-grow="${key}"]`);
      if (paths.length === 0) continue;
      pending.push({ key, paths });
    }
    if (pending.length === 0) return;
    // Only the emphasis waits; the whole assignment is already readable.
    pending.forEach(({ key, paths }, index) => {
      animatedRef.current.add(key);
      const duration = ARROW_GROW_MS * motionScale;
      const delay = index * ARROW_GROW_STAGGER_MS * motionScale;
      for (const path of paths) {
        if (typeof path.animate !== "function") continue;
        const animation = path.animate(
          [{ strokeDashoffset: 1 }, { strokeDashoffset: 0 }],
          {
            duration,
            delay,
            easing: ARROW_GROW_EASING,
            fill: "backwards",
          },
        );
        running.current.add(animation);
        animation.onfinish = animation.oncancel = () => running.current.delete(animation);
      }
      const timer = window.setTimeout(() => {
        timersRef.current.delete(timer);
        setGrowing((previous) => {
          if (!previous.has(key)) return previous;
          const next = new Set(previous);
          next.delete(key);
          return next;
        });
      }, duration + delay);
      timersRef.current.add(timer);
    });
  });

  useEffect(() => () => {
    for (const timer of timersRef.current) window.clearTimeout(timer);
    timersRef.current.clear();
    for (const timer of retireTimersRef.current.values()) window.clearTimeout(timer);
    retireTimersRef.current.clear();
  }, []);

  return growing;
}
