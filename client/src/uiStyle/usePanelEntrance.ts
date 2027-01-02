import type { Easing, Target, TargetAndTransition } from "framer-motion";

import { useActiveUiStyle } from "./applyUiStyle";
import { isArcadeStyle, type ArcadeStyle } from "./uiStyle";

/** Moves in `count` even jumps, like CSS `steps()`. */
export const stepped = (count: number) => (progress: number) => Math.floor(progress * count) / count;

interface Entrance {
  from: Target;
  to: Target;
  ease: Easing;
  /** Length relative to the panel's own entrance, which it plays along with. */
  stretch: number;
}

/** How each style opens a panel. The open shapes overshoot the edges to spare the panel's frame. */
const ENTRANCES: Record<ArcadeStyle, Entrance> = {
  versus: {
    from: { clipPath: "polygon(48% 0%, 52% 0%, 46% 100%, 42% 100%)" },
    to: { clipPath: "polygon(-12% -10%, 125% -10%, 112% 110%, -25% 110%)" },
    ease: [0.2, 1, 0.3, 1],
    stretch: 1.3,
  },
  empress: {
    from: { clipPath: "inset(49.5% 0% 49.5% 0%)", filter: "brightness(3)" },
    to: { clipPath: "inset(-10% -10% -10% -10%)", filter: "brightness(1)" },
    ease: [0.1, 0.9, 0.2, 1],
    stretch: 1.4,
  },
  dungeon: {
    from: { clipPath: "inset(0% 46% 0% 46%)" },
    to: { clipPath: "inset(-10% -10% -10% -10%)" },
    ease: stepped(8),
    stretch: 1.5,
  },
  crimson: {
    from: { clipPath: "polygon(0% 0%, 0% 0%, 0% 100%, 0% 100%)", filter: "brightness(1.8)" },
    to: { clipPath: "polygon(-5% -5%, 105% -5%, 105% 105%, -5% 105%)", filter: "brightness(1)" },
    ease: [0.2, 0.9, 0.3, 1],
    stretch: 1.5,
  },
};

interface PanelEntrance {
  initial?: Target;
  animate?: TargetAndTransition;
  transition?: TargetAndTransition["transition"];
}

const NONE: PanelEntrance = {};

/**
 * What the active interface style adds to a panel's own Framer Motion entrance,
 * paced by that entrance's `duration` in seconds. Nothing for the default look,
 * while the style may not move, or when the panel opens at once.
 */
export function usePanelEntrance(duration: number): PanelEntrance {
  const { style, moves } = useActiveUiStyle();
  if (!isArcadeStyle(style) || !moves || duration <= 0) return NONE;
  const { from, to, ease, stretch } = ENTRANCES[style];
  const timing = { duration: duration * stretch, ease };
  return {
    initial: from,
    // Left on, the clip would cut whatever hangs outside the panel.
    animate: { ...to, transitionEnd: { clipPath: "none", filter: "none" } },
    transition: { clipPath: timing, filter: timing },
  };
}
