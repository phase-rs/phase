import { motion, useReducedMotion } from "framer-motion";
import { useEffect, useLayoutEffect, useRef, useState } from "react";

import { GAME_Z_LAYER } from "../../constants/ui.ts";
import { cardCentre } from "./paintedCard.ts";
import { PREVENTION_SHIELD_FADE, PREVENTION_SHIELD_MS, streakMsOf, usePreventionCues, type PreventionCue } from "../../animation/preventionCues.ts";

/** The top of a player's shield: under their plate, or above it when it would leave the screen there. */
function playerShieldTop({ at, size }: PreventionCue, height: number): number {
  const under = at.y + size * 0.45;
  return under + height <= window.innerHeight ? under : at.y - size * 0.45 - height;
}

const SHIELD = "M50 4 92 18v32c0 28-19 45-42 54C27 95 8 78 8 50V18z";

/** How far from its spot a shield stands, in shield widths. */
const SIDE_OFFSET = { left: -0.5, right: 0.5 };
/** How long a shield takes to move aside for the next hit's, at normal speed. */
const ASIDE_MS = 120;

function Shield({ cue }: { cue: PreventionCue }) {
  const reduced = useReducedMotion();
  const remove = usePreventionCues((s) => s.remove);
  const stamp = usePreventionCues((s) => s.stamp);
  // `speed` is the pace multiplier: a slower game holds the shield longer.
  const streakMs = streakMsOf(cue);
  const shieldMs = cue.lastsMs ?? PREVENTION_SHIELD_MS * cue.speed;
  const delayMs = cue.waitMs + streakMs;
  // A browser holds a delayed animation on its first keyframe, so a shield still waiting is hidden, not only transparent.
  const [waiting, setWaiting] = useState(delayMs > 0);
  useEffect(() => {
    const stamps = setTimeout(() => {
      setWaiting(false);
      stamp(cue.id);
    }, delayMs);
    const leaves = setTimeout(() => remove(cue.id), delayMs + shieldMs);
    return () => {
      clearTimeout(stamps);
      clearTimeout(leaves);
    };
  }, [cue.id, stamp, remove, delayMs, shieldMs]);

  const rider = useRef<HTMLDivElement>(null);
  const { at, on } = cue;
  useLayoutEffect(() => {
    if (on === undefined) return;
    let frame = 0;
    const ride = () => {
      const now = cardCentre(on);
      // A card that is gone leaves its shield where it last was.
      if (now && rider.current) rider.current.style.transform = `translate(${now.x - at.x}px, ${now.y - at.y}px)`;
      frame = requestAnimationFrame(ride);
    };
    ride();
    return () => cancelAnimationFrame(frame);
  }, [at, on]);

  const height = cue.size * 1.08;
  const top = cue.underBar ? playerShieldTop(cue, height) : cue.at.y + (cue.drop ?? 0) - height / 2;
  // Two side by side keep on the screen at a player near its edge; on a card they are no wider than it.
  const between = cue.side && cue.underBar ? Math.max(cue.size, Math.min(window.innerWidth - cue.size, cue.at.x)) : cue.at.x;
  const aside = between - cue.at.x + (cue.side ? SIDE_OFFSET[cue.side] * cue.size : 0);
  const centre = { x: cue.at.x + aside, y: top + height / 2 };
  return (
    <>
      {cue.froms.length > 0 && (
        <svg className="absolute inset-0 h-full w-full overflow-visible">
          {cue.froms.map((from, index) => (
            <motion.line
              key={index}
              x1={from.x}
              y1={from.y}
              x2={centre.x}
              y2={centre.y}
              stroke="#f87171"
              strokeWidth={4}
              strokeLinecap="round"
              initial={{ pathLength: 0.35, pathOffset: 0, opacity: 1 }}
              animate={{ pathOffset: 0.65, opacity: 0 }}
              transition={{ duration: streakMs / 1000, ease: "easeIn", opacity: { delay: (streakMs * 0.8) / 1000, duration: (streakMs * 0.2) / 1000 } }}
            />
          ))}
        </svg>
      )}
      <div ref={rider} className="absolute inset-0">
      <motion.div
        data-prevention-shield
        className="absolute flex items-center justify-center font-extrabold"
        style={{ left: cue.at.x - cue.size / 2, top, width: cue.size, height, fontSize: cue.size * 0.44, visibility: waiting ? "hidden" : "visible",
          // On a card it grows from its lower tip, so it never reaches the power and toughness below.
          originY: cue.underBar ? 0.5 : 1 }}
        // It is there on the frame of the hit; only its stamp takes a moment to settle.
        initial={reduced ? { opacity: 0, x: aside } : { opacity: 0, scale: 1.5, x: aside }}
        animate={reduced ? { opacity: [0, 1, 1, 0], x: aside } : { opacity: [0.7, 1, 1, 0], scale: [1.5, 0.94, 1, 1], x: aside }}
        transition={{ delay: delayMs / 1000, duration: shieldMs / 1000, times: [0, reduced ? 0.15 : 0.12, PREVENTION_SHIELD_FADE, 1],
          x: { duration: reduced ? 0 : (ASIDE_MS * cue.speed) / 1000, ease: "easeOut" } }}
      >
        <svg viewBox="0 0 100 108" className="absolute inset-0 h-full w-full drop-shadow-lg">
          <path d={SHIELD} fill="rgba(226,232,240,0.95)" stroke="#fbbf24" strokeWidth={6} />
        </svg>
        <span className="relative text-slate-900">
          {cue.amount}
          {/* Struck through on a slant, thick enough that the number cannot read as damage dealt. */}
          <span data-prevention-strike className="absolute left-[-35%] top-1/2 h-[0.16em] w-[170%] -translate-y-1/2 -rotate-[28deg] rounded-full bg-red-600" />
        </span>
      </motion.div>
      </div>
    </>
  );
}

/** The shields for damage that was prevented, drawn over the board. */
export function PreventionShieldLayer() {
  const cues = usePreventionCues((s) => s.cues);
  return (
    <div data-prevention-shield-layer aria-hidden className={`pointer-events-none fixed inset-0 ${GAME_Z_LAYER.preventionShield}`}>
      {cues.map((cue) => <Shield key={cue.id} cue={cue} />)}
    </div>
  );
}
