/**
 * Unplayable-card motion.
 *
 * An unplayable card picks up and drags exactly like a playable one. What
 * differs is the refusal:
 *
 * - held above the play line it wears a rose edge (#e8a0a8, 2px ring + 14px
 *   soft glow);
 * - released above the line it shakes briefly (two cycles, up to 5px,
 *   fading) where it was let go, then glides home on a cubic ease-out;
 * - clicked/tapped it hops 9px over 260ms with the same fading side shake and
 *   keeps the rose edge for 900ms;
 * - reduced motion or animation speed 0: no hop or shake; the card still
 *   wears the rose edge above the line.
 *
 * The shake/hop animate the independent CSS `translate` property, not
 * `transform`: the card's `transform` already carries the fan angle and the
 * drag offset, and both must survive the nudge untouched.
 */

/** The rose edge: 2px ring plus a soft 14px glow. */
export const UNPLAYABLE_ROSE_EDGE =
  "shadow-[0_0_0_2px_#e8a0a8,0_0_14px_3px_rgba(232,160,168,0.4)]";
/** Release shake length, in milliseconds. */
export const UNPLAYABLE_SHAKE_MS = 240;
/** Click/tap hop length, in milliseconds. */
export const UNPLAYABLE_HOP_MS = 260;
/** The glide home after the shake, in milliseconds. */
export const UNPLAYABLE_GLIDE_MS = 450;
/** Side travel cap, in pixels. */
export const UNPLAYABLE_SHAKE_PX = 5;
/** Hop height, in pixels. */
export const UNPLAYABLE_HOP_PX = 9;
/** How long a click keeps the rose edge, in milliseconds. */
export const UNPLAYABLE_ROSE_MS = 900;
/** How long the rose edge fades out, in milliseconds. It ends where the edge used to be cut. */
export const UNPLAYABLE_ROSE_FADE_MS = 340;
/**
 * The fade is a CSS animation on the card's own element, so it rides with the card and cannot
 * lag it. Each class starts it `UNPLAYABLE_ROSE_FADE_MS` before the cut it replaces: a click
 * cut at 900ms fades from 560ms; a release cut when the glide ends (shake 240ms + glide 450ms
 * = 690ms) fades from 350ms, which is 110ms into the glide. The two have their own animation names,
 * so a click followed by a refused drag on the same card starts the release fade afresh instead of
 * running the click's on with a new delay. Literal strings, so Tailwind sees them.
 */
export const UNPLAYABLE_ROSE_FADE_CLICK = "rose-edge-fade rose-edge-fade-click [--rose-fade-delay:560ms]";
export const UNPLAYABLE_ROSE_FADE_RELEASE = "rose-edge-fade rose-edge-fade-release [--rose-fade-delay:350ms]";
/** `1 - (1 - t) ** 3`, as a cubic-bezier. */
export const UNPLAYABLE_GLIDE_EASE: [number, number, number, number] = [0.215, 0.61, 0.355, 1];

export interface NudgeFrames {
  readonly translate: string[];
}

/** `sin(k * 4π) * 5 * (1 - k)`: two fading cycles. */
function shakeOffset(k: number): number {
  return Math.sin(k * Math.PI * 4) * UNPLAYABLE_SHAKE_PX * (1 - k);
}

const samples = (count: number): number[] =>
  Array.from({ length: count + 1 }, (_, index) => index / count);

/** The release shake's relative horizontal offsets. */
export function unplayableShakeFrames(count = 16): number[] {
  return samples(count).map(shakeOffset);
}

/** The click/tap hop: 9px up at half time plus the same fading side shake. */
export function unplayableHopFrames(count = 16): NudgeFrames {
  return {
    translate: samples(count).map(
      (k) => `${shakeOffset(k)}px ${-Math.sin(k * Math.PI) * UNPLAYABLE_HOP_PX}px`,
    ),
  };
}

export interface UnplayableShakeHandle {
  /** Resolves when the shake ends (immediately when motion is off). */
  readonly promise: Promise<void>;
  /** A newer pointer supersedes the refusal; stop the shake where it is. */
  stop(): void;
}

function keyframesFor(translate: readonly string[]): Keyframe[] {
  return translate.map((value, index) => ({
    translate: value,
    offset: index / (translate.length - 1),
  }));
}

/**
 * Play the release shake on `element`. Waits for it so the caller can start the
 * glide home afterwards. `still` (reduced motion or speed 0) skips it.
 */
export function playUnplayableShake(
  element: HTMLElement | null,
  still: boolean,
): UnplayableShakeHandle {
  if (still || element === null || typeof element.animate !== "function") {
    return { promise: Promise.resolve(), stop: () => {} };
  }
  const animation = element.animate(
    keyframesFor(unplayableShakeFrames().map((x) => `${x}px 0px`)),
    { duration: UNPLAYABLE_SHAKE_MS, easing: "linear" },
  );
  return {
    promise: Promise.resolve(animation.finished).then(
      () => {},
      () => {},
    ),
    stop: () => animation.cancel(),
  };
}

/** Play the click/tap hop + side shake once. */
export function animateUnplayableNudge(element: HTMLElement | null, still: boolean): void {
  if (still || element === null || typeof element.animate !== "function") return;
  element.animate(keyframesFor(unplayableHopFrames().translate), {
    duration: UNPLAYABLE_HOP_MS,
    easing: "linear",
  });
}
