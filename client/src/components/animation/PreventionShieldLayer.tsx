import { motion, useReducedMotion } from "framer-motion";
import { useEffect } from "react";

import { GAME_Z_LAYER } from "../../constants/ui.ts";
import { PREVENTION_SHIELD_MS, PREVENTION_STREAK_MS, usePreventionCues, type PreventionCue } from "../../animation/preventionCues.ts";

const SHIELD = "M50 4 92 18v32c0 28-19 45-42 54C27 95 8 78 8 50V18z";

function Shield({ cue }: { cue: PreventionCue }) {
  const reduced = useReducedMotion();
  const remove = usePreventionCues((s) => s.remove);
  // `speed` is the pace multiplier: a slower game holds the shield longer.
  const streakMs = cue.froms.length ? PREVENTION_STREAK_MS * cue.speed : 0;
  const shieldMs = PREVENTION_SHIELD_MS * cue.speed;
  useEffect(() => {
    const timer = setTimeout(() => remove(cue.id), streakMs + shieldMs);
    return () => clearTimeout(timer);
  }, [cue.id, remove, streakMs, shieldMs]);

  const height = cue.size * 1.08;
  const top = cue.underBar ? cue.at.y + cue.size * 0.45 : cue.at.y - height / 2;
  const centre = { x: cue.at.x, y: top + height / 2 };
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
      <motion.div
        data-prevention-shield
        className="absolute flex items-center justify-center font-extrabold"
        style={{ left: centre.x - cue.size / 2, top, width: cue.size, height, fontSize: cue.size * 0.44 }}
        initial={reduced ? { opacity: 0 } : { opacity: 0, scale: 1.7 }}
        animate={reduced ? { opacity: [0, 1, 1, 0] } : { opacity: [0, 1, 1, 1, 0], scale: [1.7, 0.92, 1, 1, 1] }}
        transition={{ delay: streakMs / 1000, duration: shieldMs / 1000, times: reduced ? [0, 0.15, 0.8, 1] : [0, 0.17, 0.25, 0.8, 1] }}
      >
        <svg viewBox="0 0 100 108" className="absolute inset-0 h-full w-full drop-shadow-lg">
          <path d={SHIELD} fill="rgba(226,232,240,0.95)" stroke="#fbbf24" strokeWidth={6} />
        </svg>
        <span className="relative text-slate-900">
          {cue.amount}
          {/* Struck through on a slant, thick enough that the number cannot read as damage dealt. */}
          <span className="absolute left-[-35%] top-1/2 h-[0.16em] w-[170%] -translate-y-1/2 -rotate-[28deg] rounded-full bg-red-600" />
        </span>
      </motion.div>
    </>
  );
}

/** The shields for damage that was prevented, drawn over the board. */
export function PreventionShieldLayer() {
  const cues = usePreventionCues((s) => s.cues);
  return (
    <div data-prevention-shield-layer aria-hidden className={`pointer-events-none fixed inset-0 ${GAME_Z_LAYER.boardChoiceGrid}`}>
      {cues.map((cue) => <Shield key={cue.id} cue={cue} />)}
    </div>
  );
}
