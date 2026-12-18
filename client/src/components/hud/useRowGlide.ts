import { useLayoutEffect, useRef, type RefObject } from "react";

import { useMediaQuery } from "../../hooks/useMediaQuery.ts";
import { usePresentationPace } from "../../hooks/usePresentationPace.ts";
import { useGameStore } from "../../stores/gameStore.ts";

const ITEMS = "[data-glide], [data-plate-badges] > *";

// One coordinated motion for the "Two mains" row: the frame and its items
// share row timing, entering steps stagger nearest-first, leaving steps stagger
// outermost-first, and the row closes only once the ghost's last child is gone.
const ROW_MS = 320;
const ROW_EASE = "cubic-bezier(0.4, 0, 0.2, 1)";
const ENTER_MS = 200;
// New steps wait until the neighbours that make room for them have mostly moved, so no two labels cross.
const ENTER_AFTER_MS = ROW_MS * 0.7;
const STAGGER_MS = 25;
const SLIDE_PX = 7;
const UNDERLINE_MS = 250;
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
  /** Each item's width, to tell a label that changed size from one that only moved. */
  widths: Map<string, number>;
  combat: HTMLElement | null;
  combatLeft: number;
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
  /** Its width now, and before (undefined when new). */
  width: number;
  wasWidth: number | undefined;
}

/**
 * Moves the bottom row from what it showed to what it shows now: items slide
 * from where they are drawn (so a new step takes over mid-movement), new ones
 * slide in from the side with their rank's delay, the combat steps slide out as
 * a ghost before the rest of the row closes, the turn-owner label fades when
 * its words change, and one underline glides to the current step. Only
 * `translate`, `transform` and `opacity` animate.
 *
 * It snaps at animation speed 0, with reduced motion, in a hidden tab, after a
 * resize, and whenever the game did not move forward by a step or a turn (a
 * load, an undo, a reconnect).
 */
export function useRowGlide(
  frameRef: RefObject<HTMLElement | null>,
  underlineRef: RefObject<HTMLElement | null>,
) {
  const turn = useGameStore((s) => s.gameState?.turn_number ?? 0);
  const steps = useGameStore((s) =>
    Object.values(s.gameState?.steps_started_this_turn ?? {}).reduce((sum, count) => sum + (count ?? 0), 0));
  const pace = usePresentationPace();
  const reducedMotion = useMediaQuery("(prefers-reduced-motion: reduce)");
  const seen = useRef<Seen | null>(null);
  // The ghost's last-child delay, handed from this layout effect to the
  // ResizeObserver callback that closes the row in the same frame.
  const closingDelay = useRef(0);
  // Set when labels swap in place: the band then takes its final width at once, with them.
  const swapping = useRef(false);

  useLayoutEffect(() => {
    const frame = frameRef.current;
    const underline = underlineRef.current;
    if (!frame || !underline) return;
    const before = seen.current;
    // A delay nobody consumed (the row did not change size) must not leak into the next change.
    closingDelay.current = 0;
    swapping.current = false;
    const viewport = `${window.innerWidth}x${window.innerHeight}`;
    const moved = before !== null
      && before.viewport === viewport
      && (before.turn === turn ? steps >= before.steps : turn === before.turn + 1);
    const animate = moved && pace > 0 && !reducedMotion && !document.hidden
      && typeof frame.animate === "function";

    const origin = frame.getBoundingClientRect();
    // HUD and row zoom: viewport px per CSS px inside the frame.
    const scale = origin.width / (frame.offsetWidth || 1) || 1;
    const frameCentre = origin.left + origin.width / 2;
    const lefts = new Map<string, number>();
    const widths = new Map<string, number>();
    const items: GlideItem[] = [];
    frame.querySelectorAll<HTMLElement>(ITEMS).forEach((item, index) => {
      // The hidden sizer holds copies of the combat steps that are never drawn.
      if (item.closest(".two-mains-sizer")) return;
      const key = item.dataset.glide ?? item.getAttribute("aria-label") ?? `badge-${index}`;
      const drawn = item.getBoundingClientRect().left;
      item.getAnimations?.().forEach((running) => running.cancel());
      const box = item.getBoundingClientRect();
      if (box.width === 0) return;
      const left = box.left - origin.left;
      lefts.set(key, left);
      widths.set(key, box.width);
      const centre = box.left + box.width / 2;
      items.push({
        item,
        drawn,
        boxLeft: box.left,
        left,
        distance: Math.abs(centre - frameCentre),
        enterFrom: centre <= frameCentre ? SLIDE_PX : -SLIDE_PX,
        was: animate && before ? before.lefts.get(key) : undefined,
        width: box.width,
        wasWidth: animate && before ? before.widths.get(key) : undefined,
      });
    });

    const combat = frame.querySelector<HTMLElement>("[data-testid='two-mains-combat']");
    let leaveDelay = 0;
    if (animate && before && before.combat && !combat) {
      // React has removed the steps: fade a copy out where they stood, each
      // piece sliding away from the frame's centre, outermost first.
      const ghost = before.combat.cloneNode(true) as HTMLElement;
      ghost.removeAttribute("data-testid");
      ghost.setAttribute("aria-hidden", "true");
      ghost.querySelectorAll("*").forEach((node) => {
        ["data-glide", "data-phase", "data-phase-current", "aria-label", "aria-describedby", "id"]
          .forEach((name) => node.removeAttribute(name));
      });
      ghost.inert = true;
      ghost.classList.add("two-mains-ghost");
      ghost.style.left = `${before.combatLeft / scale}px`;
      frame.append(ghost);
      const children = Array.from(ghost.children)
        .filter((node): node is HTMLElement => node instanceof HTMLElement);
      const pieces = children.length > 0 ? children : [ghost];
      leaveDelay = (ENTER_MS + (pieces.length - 1) * STAGGER_MS) * pace;
      closingDelay.current = leaveDelay;
      const ordered = pieces
        .map((node) => {
          const rect = node.getBoundingClientRect();
          return { node, centre: rect.left + rect.width / 2 };
        })
        .sort((a, b) => Math.abs(b.centre - frameCentre) - Math.abs(a.centre - frameCentre));
      const animations = ordered.map(({ node, centre }, rank) => {
        const outward = centre <= frameCentre ? -SLIDE_PX : SLIDE_PX;
        return node.animate(
          [{ opacity: 1, translate: "0 0" }, { opacity: 0, translate: `${outward}px 0` }],
          {
            duration: ENTER_MS * pace,
            easing: ROW_EASE,
            delay: rank * STAGGER_MS * pace,
            fill: "forwards",
          },
        );
      });
      const last = animations.at(-1);
      if (last) last.onfinish = () => ghost.remove();
      else ghost.remove();
    }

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

    // A label that changes size (an icon becoming words) is swapped in place with a fade:
    // sliding items around it would run their boxes through one another, so while any
    // label changes size the others stay at their final places too.
    const resized = items.filter((entry) => entry.was !== undefined && entry.wasWidth !== undefined && Math.abs(entry.width - entry.wasWidth) > 0.5);
    swapping.current = resized.length > 0;
    resized.forEach((entry) => {
      entry.item.animate([{ opacity: 0.15 }, { opacity: 1 }], { duration: TEXT_MS * pace, easing: ROW_EASE });
    });
    items.forEach((entry) => {
      if (!animate || entry.was === undefined || resized.length > 0) return;
      const delta = (entry.was + (entry.drawn - entry.boxLeft) - entry.left) / scale;
      if (Math.abs(delta) <= 0.5) return;
      const options: KeyframeAnimationOptions = { duration: ROW_MS * pace, easing: ROW_EASE };
      if (leaveDelay > 0) {
        options.delay = leaveDelay;
        options.fill = "backwards";
      }
      entry.item.animate([{ translate: `${delta}px 0` }, { translate: "0 0" }], options);
    });

    // One underline for the whole row, so a skip over several steps is one glide.
    const current = frame.querySelector<HTMLElement>("[data-phase-current='true']");
    const box = current?.getBoundingClientRect();
    const drawn = underline.getBoundingClientRect();
    underline.getAnimations?.().forEach((running) => running.cancel());
    if (!box || box.width === 0) {
      underline.style.opacity = "0";
    } else {
      const to = `translateX(${(box.left - origin.left) / scale}px) scaleX(${box.width / scale})`;
      const from = `translateX(${(drawn.left - origin.left) / scale}px) scaleX(${drawn.width / scale})`;
      underline.style.opacity = "1";
      underline.style.transform = to;
      if (animate && drawn.width > 0 && from !== to) {
        underline.animate([{ transform: from }, { transform: to }],
          { duration: UNDERLINE_MS * pace, easing: ROW_EASE });
      }
    }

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
      widths,
      combat,
      combatLeft: combat ? combat.getBoundingClientRect().left - origin.left : 0,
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
      const delay = closingDelay.current;
      closingDelay.current = 0;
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
        const options: KeyframeAnimationOptions = { duration: ROW_MS * pace, easing: ROW_EASE };
        if (delay > 0) {
          options.delay = delay;
          options.fill = "backwards";
        }
        frame.animate([{ translate: `${delta}px 0` }, { translate: "0px 0" }], options);
      }
      // The band is drawn wider than the row and clipped to it, so it can follow the
      // items: it opens and closes with them instead of snapping to the final width.
      const band = frame.querySelector<HTMLElement>(".two-mains-fade");
      const grew = (box.width - fromWidth) / scale;
      if (band && swapping.current) band.getAnimations?.().forEach((running) => running.cancel());
      // Growing, the band is already as wide as the row will be (items start inside it); only a
      // shrinking row keeps the band wide until its items have come in.
      else if (band && grew < -0.5) {
        const rest = `inset(0 ${BAND_SPAN_PX}px 0 ${BAND_SPAN_PX}px round 12px 12px 0 0)`;
        const start = `inset(0 ${BAND_SPAN_PX + grew}px 0 ${BAND_SPAN_PX}px round 12px 12px 0 0)`;
        const bandOptions: KeyframeAnimationOptions = { duration: ROW_MS * pace, easing: ROW_EASE };
        if (delay > 0) {
          bandOptions.delay = delay;
          bandOptions.fill = "backwards";
        }
        band.getAnimations?.().forEach((running) => running.cancel());
        band.animate([{ clipPath: start }, { clipPath: rest }], bandOptions);
      }
    });
    observer.observe(frame);
    return () => observer.disconnect();
  }, [frameRef, pace, reducedMotion]);
}
