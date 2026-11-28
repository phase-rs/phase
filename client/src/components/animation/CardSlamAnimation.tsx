import type { CombatStrikeBand } from "../../animation/combatStrike.ts";
import { FIXED_SLAM } from "../../animation/combatStrike.ts";
import { SWING_BOW_PX, swingPoseAt } from "../../animation/swingPath.ts";

/** Height of the card the swing was drawn on; its pixel distances scale from it. */
const DRAWN_CARD_HEIGHT_PX = 102;
/** Distance of the viewer from the table at that card height, for the pitch's depth. */
const PERSPECTIVE_PX = 600;
/** Spacing of the sampled pitch keyframes, in base milliseconds. */
const PITCH_SAMPLE_MS = 16;

/**
 * The whole swing's pitch as one animation added to the element's own
 * transform. `null` where element animations are unavailable.
 */
function pitchAnimation(
  element: HTMLElement,
  band: CombatStrikeBand,
  speedMultiplier: number,
  axisX: number,
  axisY: number,
  unit: number,
): Animation | null {
  if (typeof element.animate !== "function") return null;
  const totalMs = band.flightMs + band.returnMs;
  const samples = Math.ceil(totalMs / PITCH_SAMPLE_MS);
  const frames = Array.from({ length: samples + 1 }, (_, index) => {
    const { pitch } = swingPoseAt((totalMs * index) / samples, band);
    return {
      transform: `perspective(${PERSPECTIVE_PX * unit}px) rotate3d(${axisX}, ${axisY}, 0, ${pitch.toFixed(2)}deg)`,
    };
  });
  return element.animate(frames, { duration: totalMs * speedMultiplier, composite: "add" });
}

/**
 * Elements with a slam currently in flight. A collapsed identical-permanent
 * group renders one representative card for the whole swarm, so several
 * DamageDealt events in the same combat step resolve to the *same* DOM node.
 * Without this guard each would start its own rAF loop fighting over the
 * element's `translate`/`scale`. We animate it once; callers fall back to a
 * floating number for the rest (so every hit still shows a number).
 */
const activeSlams = new WeakSet<HTMLElement>();

/**
 * Arena-style card swing: animates the ACTUAL card DOM element from its
 * battlefield position along one continuous path to the target and back,
 * raising it as it goes.
 *
 * Uses the independent CSS `translate`/`scale`/`rotate`/`filter` properties so
 * the animation composes on top of Framer Motion's `transform` (rotate,
 * opacity, y) without conflict. `rotate` is the sideways lean. The pitch needs
 * perspective, which only `transform` has, so it is added on top of Framer's
 * with a composited animation. `filter` carries the lift's drop shadow; the
 * element's own inline filter is restored exactly when the swing ends.
 *
 * `start` is when the swing begins on the frame clock (`performance.now()`),
 * so an effect given the same start lands on the same frame.
 *
 * `strike` is the combat strike band carried by the effect (a powerful hit
 * raises further and creeps through a heavy wind-up); omitted, the swing is
 * the fixed `CARD_SLAM_FLIGHT_MS` flight and `CARD_SLAM_TOTAL_MS` total.
 *
 * Returns `true` if the swing started (and will fire `onImpact`), or `false`
 * if the element is already mid-slam — letting the caller show a floating
 * number instead of dropping the hit entirely.
 */
export function applyCardSlam(
  element: HTMLElement,
  targetX: number,
  targetY: number,
  speedMultiplier: number,
  onImpact: () => void,
  start: number,
  strike?: CombatStrikeBand,
): boolean {
  if (activeSlams.has(element)) return false;
  activeSlams.add(element);

  const band = strike ?? FIXED_SLAM;
  const rect = element.getBoundingClientRect();
  const dx = targetX - (rect.x + rect.width / 2);
  const dy = targetY - (rect.y + rect.height / 2);
  const distance = Math.hypot(dx, dy);
  const unit = rect.height > 0 ? rect.height / DRAWN_CARD_HEIGHT_PX : 1;
  // Unit direction toward the target; the bow goes across it.
  const ux = distance > 0 ? dx / distance : 0;
  const uy = distance > 0 ? dy / distance : 0;

  // Impact and total under pace. There is no separate recoil phase: the swing
  // is its flight followed by its return.
  const impactMs = band.flightMs * speedMultiplier;
  const totalMs = (band.flightMs + band.returnMs) * speedMultiplier;

  // Restore every property this animation writes, exactly as it found it.
  const original = {
    translate: element.style.translate,
    scale: element.style.scale,
    rotate: element.style.rotate,
    filter: element.style.filter,
    zIndex: element.style.zIndex,
  };
  // `none` cannot be composed with a drop shadow; treat it as no filter.
  const ownFilter = original.filter === "none" ? "" : original.filter;
  let impactFired = false;

  // Elevate above other cards during animation
  element.style.zIndex = "100";

  // The card pitches about the axis across its direction of travel, so the
  // leading edge dips.
  const pitching =
    distance > 0 ? pitchAnimation(element, band, speedMultiplier, -uy, ux, unit) : null;
  if (pitching) pitching.startTime = start;

  const restore = () => {
    pitching?.cancel();
    element.style.translate = original.translate;
    element.style.scale = original.scale;
    element.style.rotate = original.rotate;
    element.style.filter = original.filter;
    element.style.zIndex = original.zIndex;
    activeSlams.delete(element);
  };

  const frame = (now: number) => {
    const elapsed = now - start;

    // A swing already over (a hidden tab) rests without replaying its hit.
    if (elapsed >= totalMs) {
      restore();
      return;
    }

    if (!impactFired && elapsed >= impactMs) {
      impactFired = true;
      onImpact();
    }

    // The path is authored in base milliseconds; pace stretches all of it.
    const pose = swingPoseAt(elapsed / speedMultiplier, band);
    const bow = SWING_BOW_PX * unit * pose.lift;
    element.style.translate = `${dx * pose.s + uy * bow}px ${dy * pose.s - ux * bow}px`;

    const scale = 1 + 0.24 * pose.lift;
    element.style.scale = `${scale * (1 + pose.squash * 0.6)} ${scale * (1 - pose.squash)}`;

    element.style.rotate = pose.roll !== 0 ? `${pose.roll.toFixed(2)}deg` : original.rotate;

    const shadow =
      pose.lift > 0.02
        ? `drop-shadow(${22 * unit * pose.lift}px ${34 * unit * pose.lift}px ${7 * unit}px rgba(0, 0, 0, ${(0.68 - 0.14 * pose.lift).toFixed(2)}))`
        : "";
    element.style.filter = shadow ? (ownFilter ? `${ownFilter} ${shadow}` : shadow) : ownFilter;

    requestAnimationFrame(frame);
  };

  requestAnimationFrame(frame);
  return true;
}

/** How long a struck card takes to rock back to rest, before pace. */
export const CARD_KNOCKBACK_MS = 800;

/**
 * The struck card's knockback: pushed along the blow (`dirX`, `dirY`) and
 * pressed into the table, rocking as it settles back to rest; a bigger hit
 * rocks it further. Uses the independent `translate`/`rotate`/`scale`
 * properties and shares the slam's busy set, so the two never fight over one
 * element. Returns `false` if the element is already busy.
 */
export function applyCardKnockback(
  element: HTMLElement,
  dirX: number,
  dirY: number,
  amount: number,
  speedMultiplier: number,
): boolean {
  if (activeSlams.has(element)) return false;
  activeSlams.add(element);

  const length = Math.hypot(dirX, dirY) || 1;
  const ux = dirX / length;
  const uy = dirY / length;
  // A blow from the left rocks the card clockwise first.
  const tiltDeg = (ux >= 0 ? 1 : -1) * Math.min(4 + 1.2 * amount, 11);
  const durationMs = CARD_KNOCKBACK_MS * speedMultiplier;
  const start = performance.now();

  const frame = (now: number) => {
    const elapsed = now - start;
    if (elapsed >= durationMs) {
      element.style.translate = "";
      element.style.rotate = "";
      element.style.scale = "";
      activeSlams.delete(element);
      return;
    }
    const k = elapsed / 1000 / speedMultiplier;
    const push = 9 * (1 - Math.exp(-k * 40)) * Math.exp(-k * 6);
    element.style.translate = `${ux * push}px ${uy * push}px`;
    element.style.rotate = `${tiltDeg * Math.exp(-k * 8) * Math.sin(k * 22)}deg`;
    element.style.scale = `${1 - 0.05 * (1 - Math.exp(-k * 50)) * Math.exp(-k * 9)}`;
    requestAnimationFrame(frame);
  };

  requestAnimationFrame(frame);
  return true;
}
