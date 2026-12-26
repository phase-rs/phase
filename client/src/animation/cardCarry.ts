import { useCallback, useEffect, useLayoutEffect, useMemo, useRef } from "react";
import { animate, cancelFrame, frame, useMotionValue, useReducedMotion, useTransform } from "framer-motion";
import type { MotionValue } from "framer-motion";

import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { useUiStore } from "../stores/uiStore.ts";

export const CARD_CARRY_LIFT = 0.7;
export const CARD_CARRY_SCALE_GAIN = 0.3;
export const CARD_CARRY_REFAN_DURATION_S = 0.25;

const POSITION_FOLLOW_S = 0.01;
const VELOCITY_FOLLOW_S = 0.045;
const TILT_LIMIT = 15;

type Point = { x: number; y: number };
type Anchor = { centerX: number; centerY: number };

interface CarrySession {
  held: boolean;
  anchor: Anchor | null;
  seeded: boolean;
  sampling: boolean;
  springsSettled: boolean;
  grab: Point;
  target: Point;
  smooth: Point;
  velocity: Point;
  tiltTargets: { x: number; y: number; roll: number };
}

export interface CardCarry {
  enabled: boolean;
  /** The animation speed setting, as a multiple of each duration. */
  speed: number;
  begin: (target: Element | Anchor | null) => void;
  sample: (offset: Point, pointer?: Point) => void;
  holdForReturn: () => void;
  release: () => void;
  /** Drops the carry at once, for a carried face that is no longer drawn. */
  reset: () => void;
  transform: MotionValue<string>;
  shadowX: MotionValue<number>;
  shadowY: MotionValue<number>;
  shadowScale: MotionValue<number>;
  shadowOpacity: MotionValue<number>;
  shadowFilter: MotionValue<string>;
  sheenOpacity: MotionValue<number>;
  sheenPosition: MotionValue<string>;
  tiltX: MotionValue<number>;
  tiltY: MotionValue<number>;
}

const point = (): Point => ({ x: 0, y: 0 });
const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));
const round = (value: number) => Math.round(value * 1000) / 1000;
const scaleAt = (lift: number) => 1 + CARD_CARRY_SCALE_GAIN * Math.max(0, lift);

/** A spring at normal animation speed. */
export interface CarrySpring { stiffness: number; damping: number }

/** The same movement over `speed` times the time. */
export function springAtSpeed({ stiffness, damping }: CarrySpring, speed: number) {
  return { type: "spring" as const, stiffness: stiffness / (speed * speed), damping: damping / speed, mass: 1 };
}

function springTo(value: MotionValue<number>, target: number, stiffness: number, damping: number, rest = 0.01) {
  return animate(value, target, { type: "spring", stiffness, damping, mass: 1, restSpeed: rest, restDelta: rest });
}

export function carryFace(surface: Element): HTMLElement | null {
  return surface.querySelector<HTMLElement>("[data-card-carry]");
}

/** Carry moves the face without changing the gesture surface's layout box. */
export function carryFaceRect(surface: Element): DOMRect {
  const face = carryFace(surface)?.getBoundingClientRect();
  return face?.width && face.height ? face : surface.getBoundingClientRect();
}

function toAnchor(target: Element | Anchor | null): Anchor | null {
  if (target === null || "centerX" in target) return target;
  const { left, top, width, height } = carryFaceRect(target);
  return { centerX: left + width / 2, centerY: top + height / 2 };
}

/** Visual only: pointer displacement, release and auto-pass are owned by the gesture. */
export function useCardCarry(
  rotation = 0,
  refanDelay = 0,
  /** Seconds, or a spring, which keeps the tilt's speed when its target changes on the way. */
  refan: number | CarrySpring = CARD_CARRY_REFAN_DURATION_S,
): CardCarry {
  const reduced = useReducedMotion();
  const speed = usePreferencesStore((s) => s.animationSpeedMultiplier);
  const enabled = reduced !== true && speed > 0;
  const session = useRef<CarrySession | null>(null);
  const settleOwner = useRef(Symbol("card carry"));
  const latest = useRef({ enabled, rotation });
  latest.current = { enabled, rotation };

  const baseRotation = useMotionValue(rotation);
  const trailX = useMotionValue(0);
  const trailY = useMotionValue(0);
  const lift = useMotionValue(0);
  const tiltX = useMotionValue(0);
  const tiltY = useMotionValue(0);
  const roll = useMotionValue(0);
  const straightening = useMotionValue(0);
  const channels = useMemo(
    () => [trailX, trailY, lift, tiltX, tiltY, roll, straightening],
    [trailX, trailY, lift, tiltX, tiltY, roll, straightening],
  );
  const transform = useTransform(() =>
    `perspective(520px) translate3d(${round(trailX.get())}px, ${round(trailY.get())}px, 0) rotateX(${round(tiltX.get())}deg) rotateY(${round(tiltY.get())}deg) rotate(${round(baseRotation.get() + straightening.get() + roll.get())}deg) scale(${round(scaleAt(lift.get()))})`,
  );
  const shadowX = useTransform(() => trailX.get() + 24 * Math.max(0, lift.get()));
  const shadowY = useTransform(() => trailY.get() + 40 * Math.max(0, lift.get()));
  const shadowScale = useTransform(() => scaleAt(lift.get()));
  const shadowOpacity = useTransform(() => lift.get() > 0.03 ? Math.min(0.65, 0.8 * lift.get()) : 0);
  const shadowFilter = useTransform(() => `blur(${round(5 + 7 * Math.max(0, lift.get()))}px)`);
  const sheenOpacity = useTransform(() => Math.min(0.8, (Math.abs(tiltX.get()) + Math.abs(tiltY.get())) / 18));
  const sheenPosition = useTransform(() => `${round(50 - 3 * tiltY.get() - 2 * tiltX.get())}% 0`);

  const settle = useCallback((carry: CarrySession) => {
    if (session.current !== carry || !carry.springsSettled || carry.sampling) return;
    session.current = null;
    useUiStore.getState().setCardCarrySettling(settleOwner.current, false);
  }, []);

  const aimTilt = useCallback(() => {
    const carry = session.current;
    if (!carry?.held) return;
    const x = clamp(-carry.velocity.y * 0.05, -TILT_LIMIT, TILT_LIMIT);
    const y = clamp(carry.velocity.x * 0.05, -TILT_LIMIT, TILT_LIMIT);
    const gripSign = carry.grab.y < 0 ? -1 : 1;
    const z = clamp(carry.velocity.x * 0.018 * gripSign, -10.5, 10.5) - carry.grab.x * 0.08;
    const targets = carry.tiltTargets;
    if (x !== targets.x) springTo(tiltX, targets.x = x, 520, 38);
    if (y !== targets.y) springTo(tiltY, targets.y = y, 520, 38);
    if (z !== targets.roll) springTo(roll, targets.roll = z, 380, 28);
  }, [roll, tiltX, tiltY]);

  // Motion's frame service samples the filtered pointer input only while it
  // changes. Motion owns the springs, including the return to rest.
  const updatePointer = useCallback(({ delta }: { delta: number }) => {
    const carry = session.current;
    if (!carry) return;
    const { target, smooth, velocity } = carry;
    const dt = delta / 1000;
    const positionDecay = Math.exp(-dt / POSITION_FOLLOW_S);
    const dx = target.x - smooth.x;
    const dy = target.y - smooth.y;
    smooth.x = target.x - dx * positionDecay;
    smooth.y = target.y - dy * positionDecay;
    if (carry.held) {
      const velocityDecay = Math.exp(-dt / VELOCITY_FOLLOW_S);
      // Closed form of the two cascaded exponential filters over this frame.
      const gain = (velocityDecay - positionDecay) / (VELOCITY_FOLLOW_S - POSITION_FOLLOW_S);
      velocity.x = velocity.x * velocityDecay + dx * gain;
      velocity.y = velocity.y * velocityDecay + dy * gain;
    }
    const atTarget = Math.abs(smooth.x - target.x) < 0.01 && Math.abs(smooth.y - target.y) < 0.01;
    const still = !carry.held || (Math.abs(velocity.x) < 0.01 && Math.abs(velocity.y) < 0.01);
    if (atTarget && still) {
      smooth.x = target.x;
      smooth.y = target.y;
      velocity.x = 0;
      velocity.y = 0;
      carry.sampling = false;
      cancelFrame(updatePointer);
    }
    trailX.set(smooth.x - target.x);
    trailY.set(smooth.y - target.y);
    // Retarget after the current springs have sampled, so a fast pointer
    // cannot stop a previous spring before it has a frame to move.
    if (carry.held) frame.postRender(aimTilt);
    else settle(carry);
  }, [aimTilt, settle, trailX, trailY]);

  const begin = useCallback((target: Element | Anchor | null) => {
    if (!latest.current.enabled) return;
    // Preserve the spring pose and velocity on a re-grab, not the old pointer sample.
    cancelFrame(updatePointer);
    const anchor = toAnchor(target);
    const rotation = latest.current.rotation;
    session.current = {
      held: true, anchor, seeded: false, sampling: false, springsSettled: false,
      grab: point(), target: point(), smooth: point(), velocity: point(), tiltTargets: { x: 0, y: 0, roll: 0 },
    };
    baseRotation.jump(rotation);
    trailX.jump(0);
    trailY.jump(0);
    springTo(lift, CARD_CARRY_LIFT, 900, 52, 0.001);
    springTo(straightening, -rotation, 700, 48);
    springTo(tiltX, 0, 520, 38);
    springTo(tiltY, 0, 520, 38);
    springTo(roll, 0, 380, 28);
    useUiStore.getState().setCardCarrySettling(settleOwner.current, false);
  }, [baseRotation, lift, roll, straightening, tiltX, tiltY, trailX, trailY, updatePointer]);

  const sample = useCallback((offset: Point, pointer?: Point) => {
    const carry = session.current;
    if (!latest.current.enabled || !carry?.held) return;
    carry.target.x = offset.x;
    carry.target.y = offset.y;
    if (!carry.seeded) {
      carry.seeded = true;
      carry.smooth.x = offset.x;
      carry.smooth.y = offset.y;
      if (pointer && carry.anchor) {
        carry.grab.x = pointer.x - offset.x - carry.anchor.centerX;
        carry.grab.y = pointer.y - offset.y - carry.anchor.centerY;
      }
      aimTilt();
    } else if (!carry.sampling && (carry.smooth.x !== offset.x || carry.smooth.y !== offset.y)) {
      carry.sampling = true;
      frame.update(updatePointer, true);
    }
  }, [aimTilt, updatePointer]);

  const holdForReturn = useCallback(() => {
    if (session.current !== null) useUiStore.getState().setCardCarrySettling(settleOwner.current, true);
  }, []);

  const release = useCallback(() => {
    const carry = session.current;
    if (!carry?.held) return;
    carry.held = false;
    holdForReturn();
    void Promise.all([
      springTo(lift, 0, 180, 22, 0.001),
      springTo(tiltX, 0, 180, 20),
      springTo(tiltY, 0, 180, 20),
      springTo(roll, 0, 180, 18),
      springTo(straightening, 0, 340, 31),
    ]).then(() => {
      carry.springsSettled = true;
      settle(carry);
    });
  }, [holdForReturn, lift, roll, settle, straightening, tiltX, tiltY]);

  const reset = useCallback(() => {
    session.current = null;
    cancelFrame(updatePointer);
    for (const channel of channels) channel.jump(0);
    useUiStore.getState().setCardCarrySettling(settleOwner.current, false);
  }, [channels, updatePointer]);

  useLayoutEffect(() => {
    if (!enabled) {
      reset();
      baseRotation.jump(rotation);
      return;
    }
    if (rotation === baseRotation.get()) return;
    // A released card may still be settling: only a held one follows at once.
    if (session.current?.held) {
      // The hand holds it upright against its slot's tilt, so that follows along:
      // the card must not turn because its slot changed under it.
      straightening.jump(straightening.get() + baseRotation.get() - rotation);
      baseRotation.jump(rotation);
      springTo(straightening, -rotation, 700, 48);
      return;
    }
    if (refan === 0) {
      baseRotation.jump(rotation);
      return;
    }
    const controls = animate(baseRotation, rotation, {
      ...(typeof refan === "number"
        ? { duration: refan * speed, ease: "easeInOut" as const }
        : springAtSpeed(refan, speed)),
      delay: refanDelay * speed,
    });
    return () => controls.stop();
  }, [baseRotation, enabled, refanDelay, refan, reset, rotation, speed, straightening]);

  useEffect(() => {
    const owner = settleOwner.current;
    return () => {
      session.current = null;
      cancelFrame(updatePointer);
      cancelFrame(aimTilt);
      for (const channel of channels) channel.stop();
      useUiStore.getState().setCardCarrySettling(owner, false);
    };
  }, [aimTilt, channels, updatePointer]);

  return { enabled, speed, begin, sample, holdForReturn, release, reset, transform, shadowX, shadowY, shadowScale, shadowOpacity, shadowFilter, sheenOpacity, sheenPosition, tiltX, tiltY };
}
