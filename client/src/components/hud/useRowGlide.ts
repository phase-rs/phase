import { useLayoutEffect, useRef, type RefObject } from "react";

import { useMediaQuery } from "../../hooks/useMediaQuery.ts";
import { usePresentationPace } from "../../hooks/usePresentationPace.ts";
import { useGameStore } from "../../stores/gameStore.ts";

const ITEMS = "[data-glide], [data-plate-badges] > *";

// One coordinated motion for the "Two mains" row: the frame and its items
// share row timing, and entering items stagger nearest-first.
const ROW_MS = 240;
const ROW_EASE = "cubic-bezier(0.2, 0, 0, 1)";
const ENTER_MS = 200;
// New steps wait until the neighbours that make room for them have mostly moved, so no two labels cross.
const ENTER_AFTER_MS = ROW_MS * 0.7;
const STAGGER_MS = 25;
const SLIDE_PX = 7;
const TEXT_MS = 150;
// Matches the band's sideways overdraw in index.css (.two-mains-fade).
const BAND_SPAN_PX = 480;

interface Seen {
  turn: number;
  /** Steps begun this turn, from the engine's tally. */
  steps: number;
  viewport: string;
  /** Each item's resting left edge, from the row's frame, in viewport px. */
  lefts: Map<string, number>;
  /** The turn-owner label's text, to fade it in when it changes. */
  whoText: string | null;
}

interface GlideItem {
  item: HTMLElement;
  /** Resting left edge in the viewport, read before its animations are cancelled. */
  drawn: number;
  /** Resting left edge in the viewport after its animations are cancelled. */
  boxLeft: number;
  /** Shift from the frame's left edge to the item's left edge, in viewport px. */
  left: number;
  /** Distance of the item's centre from the frame's centre, in viewport px. */
  distance: number;
  /** Where an entering item starts, toward the frame's centre. */
  enterFrom: number;
  /** Its previous shift from the frame's left edge, or undefined when new. */
  was: number | undefined;
}

/**
 * Moves the bottom row from what it showed to what it shows now: items slide
 * from where they are drawn (so a new step takes over mid-movement), new ones
 * slide in from the side with their rank's delay, the turn-owner label fades
 * when its words change, and the frame follows the row's centre. Only
 * `translate`, `clip-path` and `opacity` animate.
 *
 * It snaps at animation speed 0, with reduced motion, in a hidden tab, after a
 * resize, and whenever the game did not move forward by a step or a turn (a
 * load, an undo, a reconnect).
 */
export function useRowGlide(frameRef: RefObject<HTMLElement | null>, snapRef?: RefObject<boolean>) {
  const turn = useGameStore((s) => s.gameState?.turn_number ?? 0);
  const steps = useGameStore((s) =>
    Object.values(s.gameState?.steps_started_this_turn ?? {}).reduce((sum, count) => sum + (count ?? 0), 0));
  const pace = usePresentationPace();
  const reducedMotion = useMediaQuery("(prefers-reduced-motion: reduce)");
  const seen = useRef<Seen | null>(null);

  useLayoutEffect(() => {
    const frame = frameRef.current;
    if (!frame) return;
    const before = seen.current;
    const viewport = `${window.innerWidth}x${window.innerHeight}`;
    // A render that did not start a new step or turn, while a glide is still in flight, leaves the glide alone: re-basing it
    // would restart every item's animation a frame or two after it began (the same motion, played twice). The glide already ends
    // on the row's resting layout, which is where the new render puts it too.
    if (before !== null && before.turn === turn && before.steps === steps && before.viewport === viewport
      && typeof frame.getAnimations === "function"
      && frame.getAnimations({ subtree: true }).some((running) => running.playState === "running"
        && !(running instanceof CSSTransition) && !(running instanceof CSSAnimation))) return;
    const moved = before !== null
      && before.viewport === viewport
      && (before.turn === turn ? steps >= before.steps : turn === before.turn + 1);
    // `snapRef` is set while the bar re-fits to a new width: the passes of that ladder are layout, not a step change, and a
    // glide started by one would make the next pass read the row as moving.
    // Only a step or a turn moving forward glides the row. A re-fit (a resize, a badge or a pip appearing, the ladder's own passes)
    // snaps: a glide it started would be read by the next fit pass as the row still moving.
    const advanced = before !== null && (before.turn !== turn || before.steps !== steps);
    const animate = moved && advanced && pace > 0 && !reducedMotion && !document.hidden && snapRef?.current !== true
      && typeof frame.animate === "function";

    const origin = frame.getBoundingClientRect();
    // HUD and row zoom: viewport px per CSS px inside the frame.
    const scale = origin.width / (frame.offsetWidth || 1) || 1;
    const frameCentre = origin.left + origin.width / 2;
    const lefts = new Map<string, number>();
    const items: GlideItem[] = [];
    frame.querySelectorAll<HTMLElement>(ITEMS).forEach((item, index) => {
      const key = item.dataset.glide ?? item.getAttribute("aria-label") ?? `badge-${index}`;
      const drawn = item.getBoundingClientRect().left;
      item.getAnimations?.().forEach((running) => running.cancel());
      const box = item.getBoundingClientRect();
      if (box.width === 0) return;
      const left = box.left - origin.left;
      lefts.set(key, left);
      const centre = box.left + box.width / 2;
      items.push({
        item,
        drawn,
        boxLeft: box.left,
        left,
        distance: Math.abs(centre - frameCentre),
        enterFrom: centre <= frameCentre ? SLIDE_PX : -SLIDE_PX,
        was: animate && before ? before.lefts.get(key) : undefined,
      });
    });

    // New items need the frame's centre to pick their slide direction and
    // rank; nearest to the centre enters first.
    items
      .filter((entry) => animate && entry.was === undefined)
      .sort((a, b) => a.distance - b.distance)
      .forEach((entry, rank) => {
        entry.item.animate(
          [{ opacity: 0, translate: `${entry.enterFrom}px 0` }, { opacity: 1, translate: "0 0" }],
          {
            duration: ENTER_MS * pace,
            easing: ROW_EASE,
            delay: (ENTER_AFTER_MS + rank * STAGGER_MS) * pace,
            fill: "backwards",
          },
        );
      });

    items.forEach((entry) => {
      if (!animate || entry.was === undefined) return;
      const delta = (entry.was + (entry.drawn - entry.boxLeft) - entry.left) / scale;
      if (Math.abs(delta) <= 0.5) return;
      entry.item.animate([{ translate: `${delta}px 0` }, { translate: "0 0" }],
        { duration: ROW_MS * pace, easing: ROW_EASE });
    });

    // The turn-owner label's words change without a DOM swap; fade the new
    // text in instead of letting it jump.
    const who = frame.querySelector<HTMLElement>(".two-mains-who");
    const whoText = who?.textContent ?? null;
    if (animate && who && before && before.whoText !== whoText) {
      who.animate([{ opacity: 0 }, { opacity: 1 }], { duration: TEXT_MS * pace, easing: ROW_EASE });
    }

    seen.current = {
      turn,
      steps,
      viewport,
      lefts,
      whoText,
    };
  });
  // The row stays centred on the hand's line, so a change in its width moves
  // its left edge. A size change reaches this observer after layout and before
  // paint, so the row can glide from where it stood and no frame shows the jump.
  useLayoutEffect(() => {
    const frame = frameRef.current;
    if (!frame || typeof ResizeObserver === "undefined" || typeof frame.animate !== "function") return;
    let last = frame.getBoundingClientRect().left;
    let lastWidth = frame.getBoundingClientRect().width;
    let lastViewport = `${window.innerWidth}x${window.innerHeight}`;
    const observer = new ResizeObserver(() => {
      const gliding = frame.getAnimations?.().some((running) => running.playState === "running") ?? false;
      const drawn = frame.getBoundingClientRect().left;
      frame.getAnimations?.().forEach((running) => running.cancel());
      const box = frame.getBoundingClientRect();
      const viewport = `${window.innerWidth}x${window.innerHeight}`;
      const from = gliding ? drawn : last;
      const same = viewport === lastViewport;
      const fromWidth = lastWidth;
      last = box.left;
      lastWidth = box.width;
      lastViewport = viewport;
      // A resized window re-lays everything out: that snaps, like the rest of the row.
      if (!same || pace <= 0 || reducedMotion || document.hidden) return;
      const scale = box.width / (frame.offsetWidth || 1) || 1;
      const delta = (from - box.left) / scale;
      if (Math.abs(delta) > 0.5) {
        frame.animate([{ translate: `${delta}px 0` }, { translate: "0px 0" }],
          { duration: ROW_MS * pace, easing: ROW_EASE });
      }
      // The band is drawn wider than the row and clipped to it, so it can follow the
      // items: it opens and closes with them instead of snapping to the final width.
      const band = frame.querySelector<HTMLElement>(".two-mains-fade");
      const grew = (box.width - fromWidth) / scale;
      // Growing, the band is already as wide as the row will be (items start inside it); only a
      // shrinking row keeps the band wide until its items have come in.
      if (band && grew < -0.5) {
        const rest = `inset(0 ${BAND_SPAN_PX}px 0 ${BAND_SPAN_PX}px round 12px 12px 0 0)`;
        const start = `inset(0 ${BAND_SPAN_PX + grew}px 0 ${BAND_SPAN_PX}px round 12px 12px 0 0)`;
        band.getAnimations?.().forEach((running) => running.cancel());
        band.animate([{ clipPath: start }, { clipPath: rest }], { duration: ROW_MS * pace, easing: ROW_EASE });
      }
    });
    observer.observe(frame);
    return () => observer.disconnect();
  }, [frameRef, pace, reducedMotion]);
}
