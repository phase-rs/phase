import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useAnimationStore } from "../../../../stores/animationStore.ts";
import { type DiceRollPayload, useUiStore } from "../../../../stores/uiStore.ts";
import { markSeatReplay, sendPressCancel } from "../../../board/seatActivation.ts";
import { createQuietTurns, HOVER_QUIET_MS, MISSED_QUIET_MS, PATIENCE_MS, QUIET_MS, type QuietTurns } from "../quietTurns.ts";

const FRAMES_MS = 40;

let turns: QuietTurns;
let missed: boolean;

/** Whether a quiet turn asked for now comes within `ms`. */
function asked() {
  const settled = vi.fn();
  void turns.quiet().then(settled);
  return settled;
}

const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms);

beforeEach(async () => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
  missed = false;
  turns = createQuietTurns(() => missed);
  await pass(QUIET_MS + FRAMES_MS);
});

afterEach(() => {
  turns.dispose();
  document.body.replaceChildren();
  useAnimationStore.setState({ isPlaying: false });
  useUiStore.setState({ isDragging: false, diceRoll: null });
  Reflect.deleteProperty(document, "getAnimations");
  Reflect.deleteProperty(document, "hidden");
  Reflect.deleteProperty(document, "visibilityState");
  vi.useRealTimers();
});

describe("quiet turns", () => {
  it("follow one another without a new wait on a still board", async () => {
    for (let turn = 0; turn < 3; turn += 1) {
      const settled = asked();
      expect(settled).not.toHaveBeenCalled();
      await pass(FRAMES_MS);
      expect(settled).toHaveBeenCalledTimes(1);
    }
  });

  it.each([
    [
      "a press",
      () => {
        window.dispatchEvent(new PointerEvent("pointerdown"));
        window.dispatchEvent(new PointerEvent("pointerup"));
      },
      QUIET_MS,
    ],
    [
      "a key",
      () => {
        window.dispatchEvent(new KeyboardEvent("keydown"));
        window.dispatchEvent(new KeyboardEvent("keyup"));
      },
      QUIET_MS,
    ],
    // An inner container's scroll does not bubble to the window.
    ["a scroll", () => document.body.dispatchEvent(new Event("scroll")), QUIET_MS],
    ["a wheel", () => document.body.dispatchEvent(new Event("wheel")), QUIET_MS],
    ["a lift", () => document.body.dispatchEvent(new Event("pointerup")), QUIET_MS],
    ["a press the browser takes away", () => document.body.dispatchEvent(new Event("pointercancel")), QUIET_MS],
    ["a drag's movement", () => window.dispatchEvent(new PointerEvent("pointermove", { buttons: 1 })), QUIET_MS],
    ["a pointer passing over", () => window.dispatchEvent(new PointerEvent("pointermove")), HOVER_QUIET_MS],
  ])("wait after %s", async (_what, disturb, quietMs) => {
    disturb();
    const settled = asked();
    await pass(quietMs - FRAMES_MS);
    expect(settled).not.toHaveBeenCalled();
    await pass(2 * FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  const HOLDS: Array<[string, () => void, () => void]> = [
    ["a step plays", () => useAnimationStore.setState({ isPlaying: true }), () => useAnimationStore.setState({ isPlaying: false })],
    ["a card is dragged", () => useUiStore.setState({ isDragging: true }), () => useUiStore.setState({ isDragging: false })],
    ["dice roll", () => useUiStore.setState({ diceRoll: {} as DiceRollPayload }), () => useUiStore.setState({ diceRoll: null })],
  ];

  it.each(HOLDS)("wait while %s, and keep the patience for afterwards", async (_what, start, stop) => {
    start();
    const settled = asked();
    await pass(PATIENCE_MS + QUIET_MS);
    expect(settled).not.toHaveBeenCalled();
    stop();
    // The hold took none of the patience: cards that glide to their places afterwards still count.
    await busy("spring", 1000);
    expect(settled).not.toHaveBeenCalled();
    await pass(QUIET_MS + FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  /** A card's style written every frame, a finite animation, or a pointer passing over, for `ms`. */
  async function busy(kind: "spring" | "animation" | "hover", ms: number) {
    const card = document.createElement("div");
    // Adding a card is a movement of its own; a pointer passes over a board that rests.
    if (kind !== "hover") document.body.appendChild(card);
    let running = true;
    if (kind === "animation") {
      Object.assign(document, {
        getAnimations: () => (running ? [{ playState: "running", effect: { target: card, getComputedTiming: () => ({ endTime: 200 }) } }] : []),
      });
    }
    for (let at = 0; at < ms; at += 16) {
      if (kind === "spring") card.style.transform = `translateY(${at}px)`;
      if (kind === "hover") window.dispatchEvent(new PointerEvent("pointermove"));
      await pass(16);
    }
    running = false;
  }

  it.each(["spring", "animation", "hover"] as const)("wait during a %s", async (kind) => {
    const settled = asked();
    await busy(kind, 1000);
    expect(settled).not.toHaveBeenCalled();
    await pass(QUIET_MS + FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("after a missed effect ignore passing pointers, but still wait during a movement and a shorter rest", async () => {
    missed = true;
    const hovered = asked();
    await busy("hover", 2 * FRAMES_MS);
    expect(hovered).toHaveBeenCalledTimes(1);

    const moved = asked();
    await busy("spring", 1000);
    expect(moved).not.toHaveBeenCalled();
    await pass(MISSED_QUIET_MS + FRAMES_MS);
    expect(moved).toHaveBeenCalledTimes(1);
  });

  it.each(HOLDS)("wait while %s and a moment longer, even once patience is over", async (_what, start, stop) => {
    asked();
    await busy("spring", PATIENCE_MS + FRAMES_MS);
    start();
    const settled = asked();
    await busy("spring", 1000);
    expect(settled).not.toHaveBeenCalled();
    stop();
    await busy("spring", MISSED_QUIET_MS - FRAMES_MS);
    expect(settled).not.toHaveBeenCalled();
    await busy("spring", 2 * FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  /** A turn asked for, with only its frame's check run: the board is quiet, so the work is queued. */
  async function queued() {
    // One turn first, so that the still frames are counted already.
    asked();
    await pass(FRAMES_MS);
    const settled = asked();
    vi.advanceTimersToNextTimer();
    expect(settled).not.toHaveBeenCalled();
    return settled;
  }

  it("do the queued work in the next task", async () => {
    const settled = await queued();
    await vi.advanceTimersToNextTimerAsync();
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it.each([
    [
      "a press",
      () => { window.dispatchEvent(new PointerEvent("pointerdown")); },
      () => { window.dispatchEvent(new PointerEvent("pointerup")); },
    ],
    ...HOLDS,
  ])(
    "go back to waiting when %s between the check and the work",
    async (_what, start, stop) => {
      const settled = await queued();
      start();
      await pass(QUIET_MS - FRAMES_MS);
      expect(settled).not.toHaveBeenCalled();
      stop();
      await pass(QUIET_MS + FRAMES_MS);
      expect(settled).toHaveBeenCalledTimes(1);
    },
  );

  it("wait while a stationary pointer is held, and QUIET_MS after release", async () => {
    const settled = await queued();
    window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 1, pointerType: "touch", isPrimary: true }));
    await pass(600);
    expect(settled).not.toHaveBeenCalled();
    window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 1, pointerType: "touch", isPrimary: true }));
    await pass(QUIET_MS - FRAMES_MS);
    expect(settled).not.toHaveBeenCalled();
    await pass(2 * FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("wait while a stationary pointer is held, and QUIET_MS after pointercancel", async () => {
    const settled = await queued();
    window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 1, pointerType: "touch", isPrimary: true }));
    await pass(600);
    expect(settled).not.toHaveBeenCalled();
    window.dispatchEvent(new PointerEvent("pointercancel", { pointerId: 1, pointerType: "touch", isPrimary: true }));
    await pass(QUIET_MS - FRAMES_MS);
    expect(settled).not.toHaveBeenCalled();
    await pass(2 * FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("stay held while a second finger lifts and the first stays down", async () => {
    window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 1, pointerType: "touch", isPrimary: true }));
    window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 2, pointerType: "touch" }));
    const settled = asked();
    await pass(600);
    expect(settled).not.toHaveBeenCalled();
    window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 2, pointerType: "touch" }));
    await pass(QUIET_MS + FRAMES_MS);
    expect(settled).not.toHaveBeenCalled();
    window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 1, pointerType: "touch", isPrimary: true }));
    await pass(QUIET_MS - FRAMES_MS);
    expect(settled).not.toHaveBeenCalled();
    await pass(2 * FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("release held pointers and keys on window blur", async () => {
    window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 1, pointerType: "touch", isPrimary: true }));
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "a" }));
    const settled = asked();
    await pass(600);
    expect(settled).not.toHaveBeenCalled();
    window.dispatchEvent(new Event("blur"));
    await pass(QUIET_MS - FRAMES_MS);
    expect(settled).not.toHaveBeenCalled();
    await pass(2 * FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("keep a press held when focus moves from one element to another", async () => {
    const field = document.body.appendChild(document.createElement("input"));
    field.focus();
    window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 1, pointerType: "mouse", isPrimary: true, buttons: 1 }));
    const settled = asked();
    field.blur();
    await pass(600);
    expect(settled).not.toHaveBeenCalled();
  });

  it("keep a press held when the app calls off its own stale press", async () => {
    const card = document.body.appendChild(document.createElement("div"));
    card.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, pointerId: 1, pointerType: "touch", isPrimary: true }));
    const settled = asked();
    sendPressCancel([card], { pointerId: 1, pointerType: "touch", isPrimary: true, button: 0 });
    await pass(600);
    expect(settled).not.toHaveBeenCalled();
  });

  it("take no hold from a press that a seat replays", async () => {
    const real = new PointerEvent("pointerdown", { pointerId: 1, pointerType: "touch", isPrimary: true });
    const replay = new PointerEvent("pointerdown", { pointerId: 1, pointerType: "touch", isPrimary: true });
    markSeatReplay(replay, real);
    window.dispatchEvent(replay);
    const settled = asked();
    await pass(QUIET_MS + FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("hold no Caps Lock, which gets no keyup until it is turned off", async () => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "CapsLock", code: "CapsLock" }));
    const settled = asked();
    await pass(QUIET_MS + FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("let a key go under another character, as with Shift lifted first", async () => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "A", code: "KeyA" }));
    const settled = asked();
    window.dispatchEvent(new KeyboardEvent("keyup", { key: "a", code: "KeyA" }));
    await pass(QUIET_MS + FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("release held pointers and keys when the page becomes hidden", async () => {
    window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 1, pointerType: "touch", isPrimary: true }));
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "a" }));
    const settled = asked();
    await pass(600);
    expect(settled).not.toHaveBeenCalled();
    Object.defineProperties(document, {
      hidden: { value: true, configurable: true },
      visibilityState: { value: "hidden", configurable: true },
    });
    document.dispatchEvent(new Event("visibilitychange"));
    await pass(QUIET_MS - FRAMES_MS);
    expect(settled).not.toHaveBeenCalled();
    await pass(2 * FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("forget a lost touch release at the next primary pointerdown", async () => {
    window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 1, pointerType: "touch", isPrimary: true }));
    const settled = asked();
    await pass(600);
    expect(settled).not.toHaveBeenCalled();
    window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 2, pointerType: "touch", isPrimary: true }));
    window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 2, pointerType: "touch", isPrimary: true }));
    await pass(QUIET_MS - FRAMES_MS);
    expect(settled).not.toHaveBeenCalled();
    await pass(2 * FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("release a mouse whose button was lifted outside the window on its next move", async () => {
    window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 1, pointerType: "mouse", isPrimary: true, buttons: 1 }));
    const settled = asked();
    await pass(600);
    expect(settled).not.toHaveBeenCalled();
    window.dispatchEvent(new PointerEvent("pointermove", { pointerId: 1, pointerType: "mouse", buttons: 0 }));
    await pass(QUIET_MS - FRAMES_MS);
    expect(settled).not.toHaveBeenCalled();
    await pass(2 * FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("wait while a key is held, and until QUIET_MS after keyup", async () => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "a" }));
    const settled = asked();
    await pass(600);
    expect(settled).not.toHaveBeenCalled();
    window.dispatchEvent(new KeyboardEvent("keyup", { key: "a" }));
    await pass(QUIET_MS - FRAMES_MS);
    expect(settled).not.toHaveBeenCalled();
    await pass(2 * FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("release every held key when Meta lifts", async () => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "a" }));
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Meta" }));
    const settled = asked();
    await pass(600);
    expect(settled).not.toHaveBeenCalled();
    window.dispatchEvent(new KeyboardEvent("keyup", { key: "Meta" }));
    await pass(QUIET_MS - FRAMES_MS);
    expect(settled).not.toHaveBeenCalled();
    await pass(2 * FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("wait for two still frames where one frame outlasts the shorter rest", async () => {
    missed = true;
    vi.stubGlobal("requestAnimationFrame", (run: () => void) => setTimeout(run, 125));
    const card = document.body.appendChild(document.createElement("div"));
    const settled = asked();
    // The spring writes just after the check of each frame.
    await pass(1);
    for (let frame = 1; frame <= 8; frame += 1) {
      card.style.transform = `translateY(${frame}px)`;
      await pass(125);
    }
    expect(settled).not.toHaveBeenCalled();
    await pass(250);
    expect(settled).toHaveBeenCalledTimes(1);
    vi.unstubAllGlobals();
  });

  it("come on a board that never rests once the patience has run out, except after a press", async () => {
    const settled = asked();
    await busy("spring", PATIENCE_MS - 2 * FRAMES_MS);
    expect(settled).not.toHaveBeenCalled();
    await busy("spring", 3 * FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);

    window.dispatchEvent(new PointerEvent("pointerdown"));
    window.dispatchEvent(new PointerEvent("pointerup"));
    const pressed = asked();
    await pass(QUIET_MS - FRAMES_MS);
    expect(pressed).not.toHaveBeenCalled();
    await pass(2 * FRAMES_MS);
    expect(pressed).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["an arrow overlay drawing itself", "data-arrow-overlay", (el: HTMLElement, at: number) => { el.style.left = `${at}px`; }],
    ["decoration that loops", "data-ambient-motion", (el: HTMLElement, at: number) => { el.style.transform = `translateY(${at}px)`; }],
    ["a glow on a card", "data-permanent-card", (el: HTMLElement, at: number) => { el.style.boxShadow = `0 0 ${at}px red`; }],
  ])("ignore %s", async (_what, attribute, change) => {
    const host = document.createElement("div");
    host.setAttribute(attribute, "");
    const inner = host.appendChild(document.createElement("div"));
    document.body.appendChild(host);
    await pass(QUIET_MS + FRAMES_MS);
    const settled = asked();
    for (let at = 1; at <= 3; at += 1) {
      change(inner, at);
      await pass(16);
    }
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("wait after a card is added", async () => {
    document.body.appendChild(document.createElement("div"));
    const settled = asked();
    await pass(QUIET_MS - FRAMES_MS);
    expect(settled).not.toHaveBeenCalled();
    await pass(2 * FRAMES_MS);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("never come after dispose, and the board is no longer watched", async () => {
    const added = vi.spyOn(window, "addEventListener");
    const removed = vi.spyOn(window, "removeEventListener");
    const unwatched = vi.spyOn(MutationObserver.prototype, "disconnect");
    turns.dispose();
    removed.mockClear();
    unwatched.mockClear();
    turns = createQuietTurns(() => missed);
    const settled = asked();
    turns.dispose();
    await pass(PATIENCE_MS);
    void turns.quiet().then(settled);
    await pass(PATIENCE_MS);
    expect(settled).not.toHaveBeenCalled();
    const listeners = (calls: unknown[][]) => calls.map(([type, listener, options]) => [type, listener, (options as { capture: boolean }).capture]);
    expect(added.mock.calls.length).toBeGreaterThan(6);
    expect(listeners(removed.mock.calls)).toEqual(listeners(added.mock.calls));
    expect(unwatched).toHaveBeenCalledTimes(1);
    vi.restoreAllMocks();
  });
});
