import { cleanup, render } from "@testing-library/react";
import type { HTMLAttributes, Ref } from "react";
import type * as FramerMotion from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { DialogShell } from "../DialogShell.tsx";

interface DialogMotion extends HTMLAttributes<HTMLDivElement> {
  ref?: Ref<HTMLDivElement>;
  initial?: unknown;
  animate?: { transition: { duration: number } };
  // Must carry no transition of its own: Motion resolves an explicit target
  // transition ahead of the top-level default, so an exit-local transition
  // (e.g. a hardcoded 200ms) would silently override `transition` below and
  // pass every other assertion in this file.
  exit?: { transition?: { duration: number } };
  // The top-level `transition` prop: `exit` above carries no transition of
  // its own, so this is what actually paces the exit. A fixed-200ms exit
  // would leave `animate.transition.duration` (checked above) untouched.
  transition?: { duration: number };
}

const motionState = vi.hoisted(() => ({ reduced: false, dialogs: [] as DialogMotion[] }));

vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof FramerMotion>();
  // This hoisted factory runs before the file's React imports initialize.
  const { createElement } = await import("react");
  function MotionDiv(props: DialogMotion) {
    motionState.dialogs.push(props);
    return createElement("div", {
      ref: props.ref,
      className: props.className,
      role: props.role,
      "aria-labelledby": props["aria-labelledby"],
    }, props.children);
  }
  return { ...actual, useReducedMotion: () => motionState.reduced, motion: { ...actual.motion, div: MotionDiv } };
});

const preferences = usePreferencesStore.getState();

beforeEach(() => {
  motionState.reduced = false;
  motionState.dialogs.length = 0;
});

afterEach(() => {
  cleanup();
  usePreferencesStore.setState(preferences);
});

describe("DialogShell effects pacing", () => {
  it.each([
    { name: "normal", speed: 1, effects: 1, reduced: false, duration: 0.2 },
    { name: "slow effects", speed: 1, effects: 2, reduced: false, duration: 0.4 },
    { name: "fast effects", speed: 1, effects: 0.5, reduced: false, duration: 0.1 },
    { name: "combined global and effects speed", speed: 2, effects: 1.5, reduced: false, duration: 0.6 },
    { name: "instant effects", speed: 1, effects: 0, reduced: false, duration: 0 },
    { name: "instant global speed", speed: 0, effects: 2, reduced: false, duration: 0 },
    { name: "reduced motion", speed: 2, effects: 2, reduced: true, duration: 0 },
  ])("uses $name for the backdrop and dialog entrance", ({ speed, effects, reduced, duration }) => {
    usePreferencesStore.setState({
      animationSpeedMultiplier: speed,
      pacingMultipliers: { ...preferences.pacingMultipliers, effects },
    });
    motionState.reduced = reduced;
    render(<DialogShell title="Choose a mode">Choices</DialogShell>);

    expect(motionState.dialogs).toHaveLength(2);
    for (const dialog of motionState.dialogs) {
      expect(dialog.animate?.transition.duration).toBeCloseTo(duration, 8);
      if (duration === 0) {
        expect(dialog.initial).toBe(false);
      } else {
        expect(dialog.initial).toMatchObject({ opacity: 0 });
      }
    }
  });

  it.each([
    { name: "normal", speed: 1, effects: 1, reduced: false, duration: 0.2 },
    { name: "slow effects", speed: 1, effects: 2, reduced: false, duration: 0.4 },
    { name: "fast effects", speed: 1, effects: 0.5, reduced: false, duration: 0.1 },
    { name: "combined global and effects speed", speed: 2, effects: 1.5, reduced: false, duration: 0.6 },
    { name: "instant effects", speed: 1, effects: 0, reduced: false, duration: 0 },
    { name: "instant global speed", speed: 0, effects: 2, reduced: false, duration: 0 },
    { name: "reduced motion", speed: 2, effects: 2, reduced: true, duration: 0 },
  ])("uses $name for the backdrop and dialog exit", ({ speed, effects, reduced, duration }) => {
    usePreferencesStore.setState({
      animationSpeedMultiplier: speed,
      pacingMultipliers: { ...preferences.pacingMultipliers, effects },
    });
    motionState.reduced = reduced;
    render(<DialogShell title="Choose a mode">Choices</DialogShell>);

    expect(motionState.dialogs).toHaveLength(2);
    for (const dialog of motionState.dialogs) {
      // `exit` carries no transition of its own, so this (not
      // `animate.transition`) is what paces the exit — a fixed 200ms exit
      // would leave every other assertion in this file green.
      expect(dialog.transition?.duration).toBeCloseTo(duration, 8);
      // Guards against exactly that regression: an exit-local transition
      // would override the top-level one above while this matrix stays
      // green on every assertion that doesn't also check `exit` itself.
      // `exit` must exist (optional chaining alone also accepts a missing one).
      expect(dialog.exit).toBeDefined();
      expect(dialog.exit?.transition).toBeUndefined();
    }
  });
});
