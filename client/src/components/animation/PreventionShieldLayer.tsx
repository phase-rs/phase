import { cancelFrame, easeOut, frame, frameData, motion, useMotionValue, useReducedMotion } from "framer-motion";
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

function shieldMidpoint(x: number, size: number): number {
  return Math.max(size, Math.min(window.innerWidth - size, x));
}

function glideRemaining(glide: NonNullable<PreventionCue["glide"]>, now: number): number {
  const progress = now <= glide.at ? 0 : Math.min(1, (now - glide.at) / glide.ms);
  return 1 - easeOut(progress);
}

function Shield({ cue }: { cue: PreventionCue }) {
  const reduced = useReducedMotion();
  const remove = usePreventionCues((s) => s.remove);
  const stamp = usePreventionCues((s) => s.stamp);
  // `speed` is the pace multiplier: a slower game holds the shield longer.
  const streakMs = streakMsOf(cue);
  const shieldMs = cue.lastsMs ?? PREVENTION_SHIELD_MS * cue.speed;
  const fadeAfterMs = cue.fadeAfterMs ?? shieldMs * PREVENTION_SHIELD_FADE;
  const delayMs = cue.waitMs + streakMs;
  const stampMs = useRef(shieldMs).current;
  // A browser holds a delayed animation on its first keyframe, so a shield still waiting is hidden, not only transparent.
  const [waiting, setWaiting] = useState(delayMs > 0);
  const [fading, setFading] = useState(false);
  useEffect(() => {
    const stamps = setTimeout(() => {
      setWaiting(false);
      stamp(cue.id);
    }, delayMs);
    return () => clearTimeout(stamps);
  }, [cue.id, stamp, delayMs]);
  useEffect(() => {
    const untilStamp = cue.stampsAt - performance.now();
    const fades = setTimeout(() => setFading(true), untilStamp + fadeAfterMs);
    const leaves = setTimeout(() => remove(cue.id), untilStamp + shieldMs);
    return () => {
      clearTimeout(fades);
      clearTimeout(leaves);
    };
  }, [cue.id, cue.stampsAt, fadeAfterMs, shieldMs, remove]);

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
  const between = cue.side && cue.underBar ? shieldMidpoint(cue.at.x, cue.size) : cue.at.x;
  const aside = between - cue.at.x + (cue.side ? SIDE_OFFSET[cue.side] * cue.size : 0);
  const { glide } = cue;
  let distance = 0;
  if (glide) {
    distance = glide.from === "right" ? glide.size : glide.size / 2;
    if (glide.from === "middle" && glide.barX !== undefined) {
      distance += glide.barX - shieldMidpoint(glide.barX, glide.size);
    }
    // Near the right edge there is less room to come from: the new shield never starts off the screen.
    distance = Math.min(distance, Math.max(0, window.innerWidth - between - glide.size));
  }
  const frameTime = frameData.timestamp <= performance.now() ? frameData.timestamp : 0;
  const x = useMotionValue(!reduced && glide ? aside + distance * glideRemaining(glide, frameTime) : aside);
  useLayoutEffect(() => {
    if (reduced || !glide) {
      x.set(aside);
      return;
    }
    // Both shields use the same clock, including a replacement that joins mid-glide.
    const slide = ({ timestamp }: { timestamp: number }) => {
      const remaining = glideRemaining(glide, timestamp);
      x.set(aside + distance * remaining);
      if (remaining === 0) cancelFrame(slide);
    };
    frame.update(slide, true);
    return () => cancelFrame(slide);
  }, [aside, distance, glide, reduced, x]);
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
        style={{ x: reduced ? aside : x, left: cue.at.x - cue.size / 2, top, width: cue.size, height, fontSize: cue.size * 0.44, visibility: waiting ? "hidden" : "visible",
          originX: cue.side === "left" ? 1 : cue.side === "right" ? 0 : 0.5,
          // On a card it grows from its lower tip, so it never reaches the power and toughness below.
          originY: cue.underBar ? 0.5 : 1 }}
        // It is there on the frame of the hit; only its stamp takes a moment to settle.
        initial={reduced ? { opacity: 0 } : { opacity: 0, scale: 1.5 }}
        animate={{ opacity: fading ? 0 : [reduced ? 0 : 0.7, 1], ...(reduced ? {} : { scale: [1.5, 0.94, 1] }) }}
        transition={{
          opacity: fading
            ? { duration: (shieldMs - fadeAfterMs) / 1000 }
            : { delay: delayMs / 1000, duration: stampMs * (reduced ? 0.15 : 0.12) / 1000 },
          scale: { delay: delayMs / 1000, duration: stampMs * PREVENTION_SHIELD_FADE / 1000, times: [0, 0.12 / PREVENTION_SHIELD_FADE, 1] },
        }}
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
