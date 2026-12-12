import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { animate, useMotionValue, useReducedMotion } from "framer-motion";
import type { MotionValue } from "framer-motion";

import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { useUiStore } from "../stores/uiStore.ts";

export const CARD_CARRY_LIFT = 0.7;
export const CARD_CARRY_SCALE_GAIN = 0.3;
export const CARD_CARRY_REFAN_DURATION_S = 0.25;

const MAX_FRAME_S = 0.05;
const SUBSTEP_S = 0.004;
const TILT_LIMIT = 15;

type Point = { x: number; y: number };
type Spring = { value: number; velocity: number };
type Anchor = { centerX: number; centerY: number };

interface CarrySimulation {
  held: boolean;
  anchor: Anchor | null;
  seeded: boolean;
  rotation: number;
  grab: Point;
  target: Point;
  smooth: Point;
  velocity: Point;
  lift: Spring;
  tiltX: Spring;
  tiltY: Spring;
  roll: Spring;
  straightening: Spring;
}

export interface CardCarry {
  enabled: boolean;
  begin: (target: Element | Anchor | null) => void;
  sample: (offset: Point, pointer?: Point) => void;
  holdForReturn: () => void;
  release: () => void;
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
const spring = (): Spring => ({ value: 0, velocity: 0 });
const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));
const round = (value: number) => Math.round(value * 1000) / 1000;
const follow = (seconds: number, dt: number) => 1 - Math.exp(-dt / seconds);
const scaleAt = (lift: number) => 1 + CARD_CARRY_SCALE_GAIN * Math.max(0, lift);

export function createCarrySimulation(rotation = 0): CarrySimulation {
  return {
    held: false,
    anchor: null,
    seeded: false,
    rotation,
    grab: point(),
    target: point(),
    smooth: point(),
    velocity: point(),
    lift: spring(),
    tiltX: spring(),
    tiltY: spring(),
    roll: spring(),
    straightening: spring(),
  };
}

export function beginCarry(sim: CarrySimulation, anchor: Anchor | null, rotation: number) {
  // Preserve the pose on a re-grab during return, but start velocity from zero.
  sim.held = true;
  sim.anchor = anchor;
  sim.rotation = rotation;
  sim.seeded = false;
  for (const p of [sim.grab, sim.target, sim.smooth, sim.velocity]) {
    p.x = 0;
    p.y = 0;
  }
}

export function sampleCarry(sim: CarrySimulation, offset: Point, pointer?: Point) {
  if (!sim.held) return;
  sim.target.x = offset.x;
  sim.target.y = offset.y;
  if (sim.seeded) return;
  sim.seeded = true;
  sim.smooth.x = offset.x;
  sim.smooth.y = offset.y;
  if (pointer && sim.anchor) {
    sim.grab.x = pointer.x - offset.x - sim.anchor.centerX;
    sim.grab.y = pointer.y - offset.y - sim.anchor.centerY;
  }
}

function step(s: Spring, target: number, stiffness: number, damping: number, dt: number) {
  s.velocity += ((target - s.value) * stiffness - s.velocity * damping) * dt;
  s.value += s.velocity * dt;
}

export function advanceCarry(sim: CarrySimulation, dt: number) {
  if (dt <= 0) return;
  const alpha = follow(0.01, dt);
  const dx = (sim.target.x - sim.smooth.x) * alpha;
  const dy = (sim.target.y - sim.smooth.y) * alpha;
  sim.smooth.x += dx;
  sim.smooth.y += dy;
  if (!sim.held) {
    step(sim.lift, 0, 180, 22, dt);
    step(sim.tiltX, 0, 180, 20, dt);
    step(sim.tiltY, 0, 180, 20, dt);
    step(sim.roll, 0, 180, 18, dt);
    step(sim.straightening, 0, 340, 31, dt);
    return;
  }
  const velocityAlpha = follow(0.045, dt);
  sim.velocity.x += (dx / dt - sim.velocity.x) * velocityAlpha;
  sim.velocity.y += (dy / dt - sim.velocity.y) * velocityAlpha;
  const gripSign = sim.grab.y < 0 ? -1 : 1;
  const roll = clamp(sim.velocity.x * 0.018 * gripSign, -10.5, 10.5) - sim.grab.x * 0.08;
  step(sim.lift, CARD_CARRY_LIFT, 900, 52, dt);
  step(sim.tiltX, clamp(-sim.velocity.y * 0.05, -TILT_LIMIT, TILT_LIMIT), 520, 38, dt);
  step(sim.tiltY, clamp(sim.velocity.x * 0.05, -TILT_LIMIT, TILT_LIMIT), 520, 38, dt);
  step(sim.roll, roll, 380, 28, dt);
  step(sim.straightening, -sim.rotation, 700, 48, dt);
}

const resting = (s: Spring, epsilon = 0.01) =>
  Math.abs(s.value) < epsilon && Math.abs(s.velocity) < epsilon;

function isAtRest(sim: CarrySimulation) {
  return !sim.held
    && Math.abs(sim.smooth.x - sim.target.x) < 0.01
    && Math.abs(sim.smooth.y - sim.target.y) < 0.01
    && resting(sim.lift, 0.001) && resting(sim.tiltX) && resting(sim.tiltY)
    && resting(sim.roll) && resting(sim.straightening);
}

export function carryTransform(sim: CarrySimulation, rotation = sim.rotation) {
  return `perspective(520px) translate3d(${round(sim.smooth.x - sim.target.x)}px, ${round(sim.smooth.y - sim.target.y)}px, 0) rotateX(${round(sim.tiltX.value)}deg) rotateY(${round(sim.tiltY.value)}deg) rotate(${round(rotation + sim.straightening.value + sim.roll.value)}deg) scale(${round(scaleAt(sim.lift.value))})`;
}

/** Carry moves the face without changing the gesture surface's layout box. */
export function carryFaceRect(surface: Element): DOMRect {
  const face = surface.querySelector("[data-card-carry]")?.getBoundingClientRect();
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
  refanDuration = CARD_CARRY_REFAN_DURATION_S,
): CardCarry {
  const reduced = useReducedMotion();
  const speed = usePreferencesStore((s) => s.animationSpeedMultiplier);
  const enabled = reduced !== true && speed > 0;
  const simulation = useRef<CarrySimulation | null>(null);
  const frame = useRef<number | null>(null);
  const lastFrame = useRef<number | null>(null);
  const refan = useRef<{ stop(): void } | null>(null);
  const settleOwner = useRef(Symbol("card carry"));
  const latest = useRef({ enabled, rotation });
  latest.current = { enabled, rotation };
  if (simulation.current === null) simulation.current = createCarrySimulation(rotation);
  const [initialTransform] = useState(() => carryTransform(createCarrySimulation(rotation)));
  const transform = useMotionValue(initialTransform);
  const shadowX = useMotionValue(0);
  const shadowY = useMotionValue(0);
  const shadowScale = useMotionValue(1);
  const shadowOpacity = useMotionValue(0);
  const shadowFilter = useMotionValue("blur(5px)");
  const sheenOpacity = useMotionValue(0);
  const sheenPosition = useMotionValue("50% 0");
  const tiltX = useMotionValue(0);
  const tiltY = useMotionValue(0);

  const publish = useCallback((sim: CarrySimulation) => {
    const lift = Math.max(0, sim.lift.value);
    const x = sim.tiltX.value;
    const y = sim.tiltY.value;
    transform.set(carryTransform(sim, latest.current.rotation));
    shadowX.set(sim.smooth.x - sim.target.x + 24 * lift);
    shadowY.set(sim.smooth.y - sim.target.y + 40 * lift);
    shadowScale.set(scaleAt(lift));
    shadowOpacity.set(lift > 0.03 ? Math.min(0.65, 0.8 * lift) : 0);
    shadowFilter.set(`blur(${round(5 + 7 * lift)}px)`);
    sheenOpacity.set(Math.min(0.8, (Math.abs(x) + Math.abs(y)) / 18));
    sheenPosition.set(`${round(50 - 3 * y - 2 * x)}% 0`);
    tiltX.set(x);
    tiltY.set(y);
  }, [shadowFilter, shadowOpacity, shadowScale, shadowX, shadowY, sheenOpacity, sheenPosition, tiltX, tiltY, transform]);

  const stop = useCallback(() => {
    if (frame.current !== null) cancelAnimationFrame(frame.current);
    frame.current = null;
    lastFrame.current = null;
    refan.current?.stop();
    refan.current = null;
  }, []);

  const tick = useCallback((now: number) => {
    const sim = simulation.current;
    if (!sim) return;
    const previous = lastFrame.current ?? now;
    lastFrame.current = now;
    const elapsed = Math.min(MAX_FRAME_S, (now - previous) / 1000);
    const steps = Math.max(1, Math.ceil(elapsed / SUBSTEP_S));
    for (let i = 0; i < steps; i += 1) advanceCarry(sim, elapsed / steps);
    if (!isAtRest(sim)) {
      publish(sim);
      frame.current = requestAnimationFrame(tick);
      return;
    }
    frame.current = null;
    lastFrame.current = null;
    simulation.current = createCarrySimulation(latest.current.rotation);
    publish(simulation.current);
    useUiStore.getState().setCardCarrySettling(settleOwner.current, false);
  }, [publish]);

  const begin = useCallback((target: Element | Anchor | null) => {
    if (!latest.current.enabled || !simulation.current) return;
    refan.current?.stop();
    refan.current = null;
    useUiStore.getState().setCardCarrySettling(settleOwner.current, false);
    beginCarry(simulation.current, toAnchor(target), latest.current.rotation);
    if (frame.current === null) frame.current = requestAnimationFrame(tick);
  }, [tick]);

  const sample = useCallback((offset: Point, pointer?: Point) => {
    if (latest.current.enabled && simulation.current) sampleCarry(simulation.current, offset, pointer);
  }, []);

  const holdForReturn = useCallback(() => {
    if (frame.current !== null) useUiStore.getState().setCardCarrySettling(settleOwner.current, true);
  }, []);

  const release = useCallback(() => {
    if (!simulation.current?.held) return;
    simulation.current.held = false;
    holdForReturn();
  }, [holdForReturn]);

  useLayoutEffect(() => {
    if (enabled) return;
    stop();
    const sim = createCarrySimulation(rotation);
    simulation.current = sim;
    publish(sim);
    useUiStore.getState().setCardCarrySettling(settleOwner.current, false);
  }, [enabled, publish, rotation, stop]);

  useLayoutEffect(() => {
    if (!enabled || frame.current !== null) return;
    const target = carryTransform(createCarrySimulation(rotation));
    if (target === transform.get()) return;
    if (refanDuration === 0) {
      transform.set(target);
      return;
    }
    const controls = animate(transform, target, {
      duration: refanDuration * speed,
      delay: refanDelay * speed,
      ease: "easeInOut",
    });
    refan.current = controls;
    return () => {
      controls.stop();
      if (refan.current === controls) refan.current = null;
    };
  }, [enabled, refanDelay, refanDuration, rotation, speed, transform]);

  useEffect(() => {
    const owner = settleOwner.current;
    return () => {
      stop();
      useUiStore.getState().setCardCarrySettling(owner, false);
    };
  }, [stop]);

  return { enabled, begin, sample, holdForReturn, release, transform, shadowX, shadowY, shadowScale, shadowOpacity, shadowFilter, sheenOpacity, sheenPosition, tiltX, tiltY };
}
