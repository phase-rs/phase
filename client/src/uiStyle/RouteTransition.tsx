import { AnimatePresence, motion, type Target, type TargetAndTransition } from "framer-motion";
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";
import { useLocation } from "react-router";

import { activeNavKey, navItemsFor } from "../components/chrome/navItems";
import { usePresentationPace } from "../hooks/usePresentationPace";
import type { ArcadeStyle } from "./uiStyle";
import { stepped } from "./usePanelEntrance";

/** Lengths are at normal animation speed; `paced` applies the player's. */
interface Cover {
  /** How many pieces it is cut into; the style's stylesheet lays them out. */
  pieces: number;
  closed: Target;
  open: (piece: number) => TargetAndTransition;
  /** The screen's name: keyframes of its whole showing. */
  word: TargetAndTransition;
}

const column = (piece: number) => piece % 8;
const row = (piece: number) => Math.floor(piece / 8);

const COVERS: Record<ArcadeStyle, Cover> = {
  versus: {
    pieces: 6,
    closed: { x: "0%", skewX: -18 },
    open: (piece) => ({
      x: piece % 2 ? "-120%" : "120%",
      transition: { duration: 0.36, ease: [0.6, 0, 0.9, 0.4], delay: 0.2 + piece * 0.028 },
    }),
    word: {
      x: ["0%", "0%", "0%", "70%"],
      scale: [2.2, 0.95, 1, 1],
      opacity: [0, 1, 1, 0],
      transition: { duration: 0.56, ease: [0.2, 1, 0.3, 1], times: [0, 0.24, 0.62, 1] },
    },
  },
  empress: {
    pieces: 2,
    closed: { y: "0%" },
    open: (piece) => ({ y: piece ? "101%" : "-101%", transition: { duration: 0.34, ease: [0.7, 0, 0.9, 0.4], delay: 0.34 } }),
    word: {
      scaleX: [1.5, 1, 1, 1],
      opacity: [0, 1, 1, 0],
      filter: ["brightness(3)", "brightness(1)", "brightness(1)", "brightness(1)"],
      transition: { duration: 0.5, ease: "easeOut", times: [0, 0.25, 0.7, 1] },
    },
  },
  dungeon: {
    pieces: 40,
    closed: { scale: 1 },
    open: (piece) => ({ scale: 0, transition: { duration: 0.24, ease: stepped(5), delay: 0.3 + (column(piece) + row(piece)) * 0.02 } }),
    word: {
      scaleX: [0, 1, 1, 1],
      opacity: [1, 1, 1, 0],
      transition: { duration: 0.56, ease: stepped(8), times: [0, 0.24, 0.74, 1] },
    },
  },
  crimson: {
    pieces: 1,
    closed: { "--hole": "-4%" },
    open: () => ({ "--hole": "110%", transition: { duration: 0.42, ease: [0.6, 0, 0.9, 0.5], delay: 0.36 } }),
    word: {
      scale: [3.6, 0.92, 1, 1, 1],
      opacity: [0, 1, 1, 1, 0],
      transition: { duration: 0.62, ease: "easeInOut", times: [0, 0.24, 0.32, 0.72, 1] },
    },
  },
};

const NAV = navItemsFor(true);

/** The same motion at the player's animation speed. */
function paced({ transition, ...target }: TargetAndTransition, pace: number): TargetAndTransition {
  const { duration = 0, delay = 0 } = transition as { duration?: number; delay?: number };
  return { ...target, transition: { ...transition, duration: duration * pace, delay: delay * pace } };
}

/**
 * Covers the screen change. The new screen is already mounted when the path
 * changes, so the cover starts closed, and opening onto it is its exit.
 */
export function RouteTransition({ style }: { style: ArcadeStyle }) {
  const { t } = useTranslation("menu");
  const { pathname, key } = useLocation();
  const pace = usePresentationPace();
  const previous = useRef(pathname);
  const [shut, setShut] = useState<{ key: string; path: string } | null>(null);

  // Before paint, so the new screen never shows ahead of its cover.
  useLayoutEffect(() => {
    if (previous.current === pathname) return;
    previous.current = pathname;
    // A match opens with its own splash.
    if (pathname.startsWith("/game/")) return;
    setShut({ key, path: pathname });
  }, [pathname, key]);

  useEffect(() => {
    if (shut) setShut(null);
  }, [shut]);

  const { pieces, closed, open, word } = COVERS[style];
  const item = shut && NAV.find((entry) => entry.key === activeNavKey(shut.path, NAV));
  return (
    <AnimatePresence>
      {shut && (
        <motion.div key={shut.key} className="rt" aria-hidden="true" data-testid="route-transition">
          {Array.from({ length: pieces }, (_, i) => (
            <motion.i key={i} initial={closed} exit={paced(open(i), pace)} style={{ "--i": i, "--col": column(i), "--row": row(i) } as CSSProperties} />
          ))}
          <motion.b initial={{ opacity: 0 }} exit={paced(word, pace)}>{item ? t(item.labelKey) : "phase.rs"}</motion.b>
        </motion.div>
      )}
    </AnimatePresence>
  );
}
