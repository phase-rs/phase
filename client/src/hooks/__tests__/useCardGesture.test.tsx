import { act, cleanup, renderHook } from "@testing-library/react";
import type { PanInfo } from "framer-motion";
import type { MouseEvent as ReactMouseEvent, PointerEvent as ReactPointerEvent } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const animation = vi.hoisted(() => ({
  animate: vi.fn(async () => undefined),
  scope: { current: null as HTMLElement | null },
  present: true,
  drag: { cancel: vi.fn() },
}));

vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useAnimate: () => [animation.scope, animation.animate],
  useIsPresent: () => animation.present,
  useDragControls: () => animation.drag,
}));

vi.mock("../../animation/unplayableCard.ts", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../animation/unplayableCard.ts")>();
  return { ...actual, fadeUnplayableRose: vi.fn(actual.fadeUnplayableRose) };
});

import { RETURN_SETTLE_FALLBACK_MS, useCardGesture } from "../useCardGesture";
import { afterReorderFlight } from "../useRestingHover.ts";
import type { CardCarry } from "../../animation/cardCarry.ts";
import { fadeUnplayableRose, UNPLAYABLE_GLIDE_MS, UNPLAYABLE_ROSE_SHADOW, UNPLAYABLE_SHAKE_MS } from "../../animation/unplayableCard.ts";
import { decideCardRelease } from "../../game/cardGesture/release";
import type { DispatchOutcome } from "../../game/dispatch";
import { useGameStore } from "../../stores/gameStore";
import { isCardGestureHeld, useUiStore } from "../../stores/uiStore";

type DragEvent = MouseEvent | TouchEvent | PointerEvent;

const pointerEvent = (type: string, pointerId = 1): DragEvent =>
  ({ type, pointerId }) as unknown as PointerEvent;

function press(pointerId = 1) {
  return { pointerId, pointerType: "touch", button: 0, isPrimary: true } as ReactPointerEvent<HTMLElement>;
}

function clickWasBlocked(handler: (event: ReactMouseEvent<HTMLElement>) => void, detail = 1, pointerId?: number) {
  const stopPropagation = vi.fn();
  handler({ detail, nativeEvent: { pointerId }, stopPropagation, preventDefault: vi.fn() } as unknown as ReactMouseEvent<HTMLElement>);
  return stopPropagation.mock.calls.length !== 0;
}

const pan = (offset: { x: number; y: number }): PanInfo => ({
  point: { x: 400 + offset.x, y: 400 + offset.y },
  offset,
  delta: { x: 0, y: 0 },
  velocity: { x: 0, y: 0 },
}) as unknown as PanInfo;

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}

/** Let the hook's settled promises and their `.then` continuations run. */
async function flush(): Promise<void> {
  await act(async () => {
    for (let i = 0; i < 8; i += 1) await Promise.resolve();
  });
}

function setup(overrides: {
  disabled?: boolean;
  eligible?: boolean;
  carry?: Pick<CardCarry, "begin" | "sample" | "holdForReturn" | "release">;
  outcome?: (call: number) => Promise<DispatchOutcome>;
  insideHand?: boolean;
  restY?: () => number;
  /** Whether a drop inside the hand changes the order. */
  reorders?: boolean;
} = {}) {
  let call = 0;
  const commitPlay = vi.fn(async (): Promise<DispatchOutcome | null> => {
    call += 1;
    return overrides.outcome ? overrides.outcome(call) : { status: "applied" };
  });
  const commitReorder = vi.fn(() => overrides.reorders ?? true);
  const onCancel = vi.fn();
  const onRelease = vi.fn();
  const { result, rerender, unmount } = renderHook(
    ({ disabled }: { disabled: boolean }) => useCardGesture({
      source: "hand",
      carry: overrides.carry,
      draggable: true,
      playable: true,
      disabled,
      restY: overrides.restY ?? (() => 0),
      decide: ({ offset }) => decideCardRelease({
        source: "hand",
        offset,
        insideHand: overrides.insideHand ?? false,
        reorderAllowed: true,
        eligible: overrides.eligible ?? true,
        disabled,
      }),
      commitPlay,
      commitReorder,
      onCancel,
      onRelease,
    }),
    { initialProps: { disabled: overrides.disabled ?? false } },
  );
  return { result, rerender, unmount, commitPlay, commitReorder, onCancel, onRelease };
}

beforeEach(() => {
  animation.animate.mockReset();
  animation.drag.cancel.mockClear();
  animation.animate.mockImplementation(async () => undefined);
  animation.scope.current = document.createElement("div");
  animation.present = true;
  useUiStore.setState({
    isDragging: false,
    cardGestureHoldOwners: new Set(),
    draggingGestureOwners: new Set(),
    cardCarrySettleOwners: new Set(),
    cardReturnPreviewOwners: new Set(),
    boardChoiceLayerActive: false,
  });
  useGameStore.setState({ pendingUndoId: null, waitingFor: null });
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  useUiStore.getState().dismissPreview();
});

describe("useCardGesture", () => {
  it("sends nothing for a drag that never passed the pan start", async () => {
    const { result, commitPlay } = setup();
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 0, y: 0 })));
    expect(commitPlay).not.toHaveBeenCalled();
    expect(animation.animate).toHaveBeenCalledWith(
      expect.anything(),
      expect.objectContaining({ x: 0, y: 0 }),
      expect.anything(),
    );
    expect(useUiStore.getState().isDragging).toBe(false);
  });

  it("returns a sideways drag without submitting", () => {
    const { result, commitPlay } = setup();
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 90, y: -10 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 90, y: -10 })));
    expect(commitPlay).not.toHaveBeenCalled();
    expect(useUiStore.getState().isDragging).toBe(false);
  });

  it("turns a reordered card on its way home towards the height of the slot a refused order gives it back", async () => {
    let y = 12;
    animation.animate.mockImplementation(() => new Promise(() => {}));
    const { result, rerender, commitReorder } = setup({ insideHand: true, restY: () => y });
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 90, y: -10 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 90, y: -10 })));
    expect(commitReorder).toHaveBeenCalledOnce();
    await vi.waitFor(() => expect(animation.animate).toHaveBeenCalledOnce());
    expect(animation.animate).toHaveBeenLastCalledWith(expect.anything(), { x: 0, y: 12 }, expect.anything());
    rerender({ disabled: false });
    expect(animation.animate).toHaveBeenCalledOnce();

    y = 40;
    rerender({ disabled: false });
    expect(animation.animate).toHaveBeenCalledTimes(2);
    expect(animation.animate).toHaveBeenLastCalledWith(expect.anything(), { x: 0, y: 40 }, expect.anything());
  });

  it("keeps the preview a card was picked up from hidden until a dropped card starts home", async () => {
    // The clear a drag asks for takes 50 ms, so the preview is still open at the drop.
    act(() => useUiStore.getState().inspectObject(7, undefined, "immediate"));
    const settle = () => useUiStore.getState().setCardCarrySettling(owner, true);
    const owner = Symbol("carry");
    animation.animate.mockImplementation(() => new Promise(() => {}));
    const { result } = setup({ insideHand: true, carry: { begin: vi.fn(), sample: vi.fn(), holdForReturn: settle, release: settle } });
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 90, y: -10 })));
    let shown = 0;
    const stop = useUiStore.subscribe((s) => {
      if (s.inspectedObjectId !== null && !s.isDragging && s.cardCarrySettleOwners.size === 0) shown += 1;
    });
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 90, y: -10 })));
    expect(useUiStore.getState().inspectedObjectId).toBe(7);
    await vi.waitFor(() => expect(animation.animate).toHaveBeenCalledOnce());
    stop();
    expect(shown).toBe(0);
    act(() => useUiStore.getState().dismissPreview());
  });

  it("holds back only the hand's own hover while a reordered card is on its way", async () => {
    let arrive: (value: undefined) => void = () => {};
    animation.animate.mockImplementation(() => new Promise<undefined>((resolve) => { arrive = resolve; }));
    const { result } = setup({ insideHand: true });
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 90, y: -10 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 90, y: -10 })));
    await vi.waitFor(() => expect(animation.animate).toHaveBeenCalledOnce());
    const hovered = vi.fn();
    expect(afterReorderFlight(hovered)).not.toBeNull();
    const calledOff = vi.fn();
    afterReorderFlight(calledOff)?.();
    // A board inspection request is accepted while hand hover waits.
    act(() => useUiStore.getState().inspectObject(77));
    expect(useUiStore.getState().inspectedObjectId).toBe(77);
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
    expect(hovered).not.toHaveBeenCalled();
    await act(async () => { arrive(undefined); });
    await vi.waitFor(() => expect(hovered).toHaveBeenCalledOnce());
    expect(calledOff).not.toHaveBeenCalled();
    expect(useUiStore.getState().inspectedObjectId).toBe(77);
    act(() => useUiStore.getState().inspectObject(null));
  });

  it("sends a card dropped back in its own slot home without holding back the hand's hover", () => {
    animation.animate.mockImplementation(() => new Promise(() => {}));
    const { result, commitReorder } = setup({ insideHand: true, reorders: false });
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 20, y: -10 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 20, y: -10 })));
    expect(commitReorder).toHaveBeenCalledOnce();
    expect(animation.animate).toHaveBeenCalledOnce();
    expect(result.current.phase).toBe("Cancelled");
    expect(afterReorderFlight(() => {})).toBeNull();
  });

  it.each(["flying", "caught"] as const)("puts a reordered card in its place when another game starts: %s", async (how) => {
    animation.animate.mockImplementation(() => new Promise(() => {}));
    const { result } = setup({ insideHand: true, restY: () => 12 });
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 90, y: -10 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 90, y: -10 })));
    await vi.waitFor(() => expect(animation.animate).toHaveBeenCalledOnce());
    if (how === "caught") act(() => result.current.surface.onPointerDownCapture(press(2)));
    const { gameSessionGeneration } = useGameStore.getState();
    try {
      act(() => useGameStore.setState({ gameSessionGeneration: gameSessionGeneration + 1 }));
      expect(result.current.phase).toBe("Idle");
      expect(animation.animate).toHaveBeenLastCalledWith(expect.anything(), { x: 0, y: 12 }, { duration: 0 });
      expect(afterReorderFlight(() => {})).toBeNull();
    } finally {
      useGameStore.setState({ gameSessionGeneration });
    }
  });

  it("counts a reordered card as home when the pointer leaving it has replaced the height of its way", async () => {
    // Motion never settles an animation of which a part was replaced.
    animation.animate.mockImplementation(() => new Promise(() => {}));
    const { result } = setup({ insideHand: true });
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 90, y: -10 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 90, y: -10 })));
    await vi.waitFor(() => expect(animation.animate).toHaveBeenCalledOnce());
    const parts = (animation.animate.mock.calls as unknown[][])[0][2] as { x: { onComplete(): void } };
    const hovered = vi.fn();
    expect(afterReorderFlight(hovered)).not.toBeNull();
    act(() => parts.x.onComplete());
    expect(result.current.phase).not.toBe("Idle");
    await vi.waitFor(() => expect(hovered).toHaveBeenCalledOnce(), { timeout: RETURN_SETTLE_FALLBACK_MS / 3 });
    expect(result.current.phase).toBe("Idle");
  });

  it("lets the hand's hover go on while a reordered card is caught, and holds it back when it flies on", async () => {
    animation.animate.mockImplementation(() => new Promise(() => {}));
    const { result, unmount } = setup({ insideHand: true });
    const free = () => {
      const callOff = afterReorderFlight(() => {});
      callOff?.();
      return callOff === null;
    };
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 90, y: -10 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 90, y: -10 })));
    await vi.waitFor(() => expect(animation.animate).toHaveBeenCalledOnce());
    expect(free()).toBe(false);
    // Its release can go missing outside the window.
    act(() => result.current.surface.onPointerDownCapture(press(2)));
    await vi.waitFor(() => expect(free()).toBe(true));
    act(() => { window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 2 })); });
    expect(free()).toBe(false);
    unmount();
    await vi.waitFor(() => expect(free()).toBe(true));
  });

  it("follows a refused order's height also when a tap stopped the way home before it began", async () => {
    let y = 12;
    animation.animate.mockImplementation(() => new Promise(() => {}));
    const { result, rerender } = setup({ insideHand: true, restY: () => y });
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 90, y: -10 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 90, y: -10 })));
    act(() => {
      result.current.surface.onPointerDownCapture(press(2));
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 2 }));
    });
    await vi.waitFor(() => expect(animation.animate).toHaveBeenCalledOnce());

    y = 40;
    rerender({ disabled: false });
    expect(animation.animate).toHaveBeenLastCalledWith(expect.anything(), { x: 0, y: 40 }, expect.anything());
  });

  it("ignores the previous press's deferred end without leaking its hold", async () => {
    const { result, onRelease } = setup();
    const firstOffset = pan({ x: 90, y: -10 });
    const secondOffset = pan({ x: 100, y: -10 });
    // Motion defers onDragEnd; the window has already seen A's pointerup.
    act(() => {
      result.current.surface.onPointerDownCapture(press(1));
      result.current.surface.onDragStart(pointerEvent("pointerdown", 1), firstOffset);
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 1 }));
      result.current.surface.onPointerDownCapture(press(2));
      result.current.surface.onDragStart(pointerEvent("pointerdown", 2), secondOffset);
    });
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup", 1), firstOffset));
    expect(onRelease).not.toHaveBeenCalled();
    expect(animation.animate).not.toHaveBeenCalled();
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);

    act(() => {
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 2 }));
      result.current.surface.onDragEnd(pointerEvent("pointerup", 2), secondOffset);
    });
    await flush();
    expect(onRelease).toHaveBeenCalledOnce();
    expect(animation.animate).toHaveBeenCalledOnce();
    expect(result.current.phase).toBe("Idle");
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
  });

  it("submits exactly one action on a flick and holds the pose until it settles", async () => {
    const settlement = deferred<{ status: "applied" }>();
    const { result, rerender, commitPlay } = setup({ outcome: () => settlement.promise });
    expect(result.current.armed).toBe(false);

    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 0, y: -90 })));
    expect(result.current.armed).toBe(true);
    expect(result.current.phase).toBe("Armed");

    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 0, y: -90 })));
    expect(commitPlay).toHaveBeenCalledTimes(1);
    expect(result.current.phase).toBe("Releasing");
    // Still held while the outcome is outstanding: auto-pass must not fire.
    expect(useUiStore.getState().isDragging).toBe(true);

    // The card has left its zone by the time the outcome arrives.
    animation.present = false;
    rerender({ disabled: false });
    await act(async () => {
      settlement.resolve({ status: "applied" });
      await settlement.promise;
    });
    await vi.waitFor(() => expect(result.current.phase).toBe("Idle"));
    expect(useUiStore.getState().isDragging).toBe(false);
    // A card that left does not spring back; its exit starts where it was let go.
    expect(animation.animate).not.toHaveBeenCalled();
  });

  it("brings home a card that is still shown after an applied play", async () => {
    const { result } = setup();
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 0, y: -90 })));
    await vi.waitFor(() => expect(animation.animate).toHaveBeenCalledTimes(1));
    await vi.waitFor(() => expect(result.current.phase).toBe("Idle"));
    expect(useUiStore.getState().isDragging).toBe(false);
  });

  it("brings the card home when the release opens the player's choice", async () => {
    const { result } = setup({ outcome: async () => null as unknown as DispatchOutcome });
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 0, y: -90 })));
    await vi.waitFor(() => expect(animation.animate).toHaveBeenCalledTimes(1));
    await vi.waitFor(() => expect(result.current.phase).toBe("Idle"));
    expect(useUiStore.getState().isDragging).toBe(false);
  });

  it.each([
    [{ status: "refused", error: new Error("nope") }, true],
    [{ status: "superseded", cause: "queue-dropped" }, false],
  ] as const)("returns an offered card after %j (refusal feedback=%s)", async (outcome, refusing) => {
    const glide = deferred<undefined>();
    Object.defineProperty(animation.scope.current, "animate", {
      configurable: true,
      value: () => ({ finished: Promise.resolve(), cancel: () => {} }),
    });
    animation.animate.mockReturnValueOnce(glide.promise);
    const { result, commitPlay } = setup({ outcome: async () => outcome });
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 0, y: -90 })));
    expect(commitPlay).toHaveBeenCalledOnce();
    await flush();
    expect(result.current.refusing).toBe(refusing);
    expect(animation.animate).toHaveBeenCalledOnce();
    expect(result.current.phase).toBe("Cancelled");
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
    glide.resolve(undefined);
    await flush();
    expect(result.current.refusing).toBe(false);
  });

  it("blocks previews through a refused release's shake and glide without holding auto-pass", async () => {
    const shake = deferred<undefined>();
    const glide = deferred<undefined>();
    Object.defineProperty(animation.scope.current, "animate", {
      value: () => ({ finished: shake.promise, cancel: () => {} }),
    });
    animation.animate.mockReturnValueOnce(glide.promise);
    const { result, commitPlay } = setup({ eligible: false });
    const lift = pan({ x: 0, y: 0 });
    const flick = pan({ x: 0, y: -90 });

    act(() => useUiStore.getState().inspectObjectSticky(7));
    expect(useUiStore.getState().inspectedObjectId).toBe(7);
    act(() => {
      result.current.surface.onDragStart(pointerEvent("pointerdown"), lift);
      result.current.surface.onDragEnd(pointerEvent("pointerup"), flick);
    });
    expect(commitPlay).not.toHaveBeenCalled();
    expect(result.current.refusing).toBe(true);
    expect(animation.animate).not.toHaveBeenCalled();
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    act(() => useUiStore.getState().inspectObject(7));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();

    shake.resolve(undefined);
    await flush();
    expect(animation.animate).toHaveBeenCalledOnce();
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
    act(() => useUiStore.getState().inspectObject(7));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();

    glide.resolve(undefined);
    await flush();
    expect(result.current.refusing).toBe(false);
    act(() => useUiStore.getState().inspectObject(7));
    expect(useUiStore.getState().inspectedObjectId).toBe(7);
  });

  it("glides and releases the carry even when the desktop shake never reports completion", async () => {
    vi.useFakeTimers();
    const neverFinished = deferred<undefined>();
    const cancel = vi.fn();
    Object.defineProperty(animation.scope.current, "animate", {
      value: () => ({ finished: neverFinished.promise, cancel }),
    });
    const carry = { begin: vi.fn(), sample: vi.fn(), holdForReturn: vi.fn(), release: vi.fn() };
    const { result } = setup({ eligible: false, carry });
    vi.mocked(fadeUnplayableRose).mockClear();
    act(() => {
      result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 }));
      result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 0, y: -90 }));
    });

    act(() => vi.advanceTimersByTime(UNPLAYABLE_SHAKE_MS));
    // A late shake cannot spend the fade: it starts with the glide.
    expect(fadeUnplayableRose).not.toHaveBeenCalled();
    expect(result.current.refusing).toBe(true);
    expect(carry.release).not.toHaveBeenCalled();
    await act(async () => { await vi.advanceTimersByTimeAsync(RETURN_SETTLE_FALLBACK_MS); });
    expect(cancel).toHaveBeenCalledOnce();
    expect(fadeUnplayableRose).toHaveBeenCalledExactlyOnceWith(expect.anything(), UNPLAYABLE_GLIDE_MS);
    expect(carry.release).toHaveBeenCalledOnce();
    expect(animation.animate).toHaveBeenCalledOnce();
    expect(result.current.refusing).toBe(false);
    expect(useUiStore.getState().cardReturnPreviewOwners.size).toBe(0);
  });

  it("holds the rose edge whole when a press pauses a refused return and lets it go again", async () => {
    Object.defineProperty(animation.scope.current, "animate", {
      configurable: true,
      value: () => ({ finished: Promise.resolve(), cancel: () => {} }),
    });
    animation.animate.mockReturnValueOnce(deferred<undefined>().promise).mockReturnValueOnce(deferred<undefined>().promise);
    const { result } = setup({ eligible: false });

    act(() => {
      result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 }));
      result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 0, y: -90 }));
    });
    await flush();
    expect(result.current.roseShadow && result.current.roseShadow.get()).toBe(UNPLAYABLE_ROSE_SHADOW);

    act(() => {
      result.current.surface.onPointerDownCapture(press(2));
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 2 }));
    });
    expect(animation.animate).toHaveBeenCalledTimes(2);
    expect(result.current.refusing).toBe(true);
    expect(result.current.roseShadow).toBe("");
  });

  it("replaces the old refusal's suppression without letting its glide settle the new refusal", async () => {
    const firstGlide = deferred<undefined>();
    const secondGlide = deferred<undefined>();
    Object.defineProperty(animation.scope.current, "animate", {
      configurable: true,
      value: () => ({ finished: Promise.resolve(), cancel: () => {} }),
    });
    animation.animate.mockReturnValueOnce(firstGlide.promise).mockReturnValueOnce(secondGlide.promise);
    const { result } = setup({ eligible: false });
    const lift = pan({ x: 0, y: 0 });
    const flick = pan({ x: 0, y: -90 });

    act(() => {
      result.current.surface.onDragStart(pointerEvent("pointerdown", 1), lift);
      result.current.surface.onDragEnd(pointerEvent("pointerup", 1), flick);
    });
    await flush();
    expect(animation.animate).toHaveBeenCalledOnce();
    expect(result.current.refusing).toBe(true);

    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown", 2), lift));
    expect(useUiStore.getState().cardReturnPreviewOwners).toEqual(new Set());
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup", 2), flick));
    await flush();
    expect(animation.animate).toHaveBeenCalledTimes(2);

    firstGlide.resolve(undefined);
    await flush();
    expect(result.current.refusing).toBe(true);
    act(() => useUiStore.getState().inspectObject(7));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();

    secondGlide.resolve(undefined);
    await flush();
    expect(result.current.refusing).toBe(false);
    act(() => useUiStore.getState().inspectObject(7));
    expect(useUiStore.getState().inspectedObjectId).toBe(7);
  });

  it("never acts on pointercancel", () => {
    const { result, commitPlay } = setup();
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointercancel"), pan({ x: 0, y: -200 })));
    expect(commitPlay).not.toHaveBeenCalled();
    expect(useUiStore.getState().isDragging).toBe(false);
  });

  it.each(["pointermove", "pointerup", "pointercancel"])("cancels before another primary pointer's %s can drive the pan", async (type) => {
    const { result, commitPlay, onCancel } = setup();
    act(() => {
      result.current.surface.onPointerDownCapture(press(1));
      result.current.surface.onDragStart(pointerEvent("pointerdown", 1), pan({ x: 0, y: -90 }));
      window.dispatchEvent(new PointerEvent(type, { pointerId: 2, pointerType: "mouse", isPrimary: true }));
      result.current.surface.onDragEnd(pointerEvent("pointerup", 2), pan({ x: 0, y: -90 }));
    });
    expect(commitPlay).not.toHaveBeenCalled();
    expect(onCancel).toHaveBeenCalledOnce();
    await vi.waitFor(() => expect(result.current.phase).toBe("Idle"));
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
  });

  it("invalidates a deferred play and the next press when the tab hides", () => {
    const { result, commitPlay } = setup();
    const offset = pan({ x: 0, y: -90 });
    act(() => {
      result.current.surface.onPointerDownCapture(press(1));
      result.current.surface.onDragStart(pointerEvent("pointerdown", 1), offset);
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 1 }));
      result.current.surface.onPointerDownCapture(press(2));
      Object.defineProperty(document, "hidden", { configurable: true, value: true });
      document.dispatchEvent(new Event("visibilitychange"));
      Object.defineProperty(document, "hidden", { configurable: true, value: false });
      result.current.surface.onDragEnd(pointerEvent("pointerup", 1), offset);
    });
    expect(commitPlay).not.toHaveBeenCalled();
  });

  it("retains the cancelled mouse guard across two separate touches", () => {
    const { result } = setup();
    act(() => {
      result.current.surface.onPointerDownCapture(Object.assign(press(1), { pointerType: "mouse" }));
      window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 2, pointerType: "touch", isPrimary: true, button: 0 }));
      result.current.surface.onPointerDownCapture(press(2));
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 2, pointerType: "touch", isPrimary: true }));
      window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 3, pointerType: "touch", isPrimary: true, button: 0 }));
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 1, pointerType: "mouse", isPrimary: true }));
    });
    expect(clickWasBlocked(result.current.surface.onClickCapture, 1, 1)).toBe(true);
  });

  it("consumes a delayed touch click after the mouse click without pointer ids", () => {
    const { result } = setup();
    act(() => {
      result.current.surface.onPointerDownCapture(press(1));
      window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 2, pointerType: "mouse", isPrimary: true, button: 0 }));
      result.current.surface.onPointerDownCapture(Object.assign(press(2), { pointerType: "mouse" }));
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 1, pointerType: "touch", isPrimary: true }));
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 2, pointerType: "mouse", isPrimary: true }));
    });
    expect(clickWasBlocked(result.current.surface.onClickCapture)).toBe(true);
    expect(clickWasBlocked(result.current.surface.onClickCapture)).toBe(true);
    expect(clickWasBlocked(result.current.surface.onClickCapture)).toBe(false);
  });

  it("retires a cancelled pen guard even when the mouse owns the new press", () => {
    const { result } = setup();
    const pen = { pointerId: 1, pointerType: "pen", isPrimary: true, button: 0 };
    act(() => {
      result.current.surface.onPointerDownCapture(Object.assign(press(1), { pointerType: "pen" }));
      window.dispatchEvent(new PointerEvent("pointerdown", { ...pen, pointerId: 2, pointerType: "mouse" }));
      result.current.surface.onPointerDownCapture(Object.assign(press(2), { pointerType: "mouse" }));
      window.dispatchEvent(new PointerEvent("pointercancel", pen));
      window.dispatchEvent(new PointerEvent("pointerdown", pen));
      result.current.surface.onPointerDownCapture(Object.assign(press(1), { pointerType: "pen" }));
      window.dispatchEvent(new PointerEvent("pointerup", pen));
    });
    expect(clickWasBlocked(result.current.surface.onClickCapture, 1, 1)).toBe(false);
  });

  it("guards both cancelled presses when the finger lifts during a mouse pan", () => {
    const { result } = setup();
    act(() => {
      result.current.surface.onPointerDownCapture(press(1));
      window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 2, pointerType: "mouse", isPrimary: true, button: 0 }));
      result.current.surface.onPointerDownCapture(Object.assign(press(2), { pointerType: "mouse" }));
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 1, isPrimary: true }));
    });
    expect(clickWasBlocked(result.current.surface.onClickCapture, 1, 1)).toBe(true);
    act(() => { window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 2, isPrimary: true })); });
    expect(clickWasBlocked(result.current.surface.onClickCapture, 1, 2)).toBe(true);
  });

  it("keeps a released play when a foreign pointer cancels the next press", () => {
    const { result, commitPlay } = setup();
    const offset = pan({ x: 0, y: -90 });
    act(() => {
      result.current.surface.onPointerDownCapture(press(1));
      result.current.surface.onDragStart(pointerEvent("pointerdown", 1), offset);
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 1 }));
      result.current.surface.onPointerDownCapture(press(2));
      window.dispatchEvent(new PointerEvent("pointermove", { pointerId: 3, isPrimary: true }));
      result.current.surface.onDragEnd(pointerEvent("pointerup", 1), offset);
    });
    expect(commitPlay).toHaveBeenCalledOnce();
  });

  it("lets a compatibility mouse click through beside a held finger", () => {
    const { result } = setup();
    act(() => {
      result.current.surface.onPointerDownCapture(press(1));
      window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 2, pointerType: "mouse", isPrimary: true, button: 0 }));
      result.current.surface.onPointerDownCapture(Object.assign(press(2), { pointerType: "mouse" }));
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 2 }));
    });
    expect(clickWasBlocked(result.current.surface.onClickCapture)).toBe(false);
    expect(clickWasBlocked(result.current.surface.onClickCapture, 1, 1)).toBe(true);
  });

  it("owns a mouse pan after cancelling a finger press on the same card", () => {
    const { result, commitPlay } = setup();
    const offset = pan({ x: 0, y: -90 });
    act(() => {
      result.current.surface.onPointerDownCapture(press(1));
      window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 2, pointerType: "mouse", isPrimary: true, button: 0 }));
      result.current.surface.onPointerDownCapture(Object.assign(press(2), { pointerType: "mouse" }));
      result.current.surface.onDragStart(pointerEvent("pointerdown", 2), offset);
      result.current.surface.onDragEnd(pointerEvent("pointerup", 2), offset);
    });
    expect(commitPlay).toHaveBeenCalledOnce();
  });

  it("cancels a live drag on the second pointerdown itself, which Framer never forwards", async () => {
    const { result, commitPlay } = setup();
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown", 1), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove", 1), pan({ x: 0, y: -90 })));
    expect(useUiStore.getState().isDragging).toBe(true);

    // The second finger never reaches `onDrag`: Framer tracks the primary
    // pointer's pan only. It must still take the gesture away.
    act(() => {
      window.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, pointerId: 2, isPrimary: false }));
    });
    await vi.waitFor(() => expect(result.current.phase).toBe("Idle"));
    expect(animation.animate).toHaveBeenCalledTimes(1);
    expect(useUiStore.getState().isDragging).toBe(false);

    // The first pointer's release acts on nothing.
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup", 1), pan({ x: 0, y: -90 })));
    expect(commitPlay).not.toHaveBeenCalled();
    expect(animation.drag.cancel).toHaveBeenCalledOnce();
  });

  it("returns the card and releases the auto-pass hold when the tab hides mid-drag", async () => {
    const { result, commitPlay, onCancel, onRelease } = setup();
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 0, y: -90 })));
    expect(useUiStore.getState().isDragging).toBe(true);

    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    act(() => document.dispatchEvent(new Event("visibilitychange")));
    Object.defineProperty(document, "hidden", { configurable: true, value: false });

    await vi.waitFor(() => expect(result.current.phase).toBe("Idle"));
    expect(animation.animate).toHaveBeenCalledTimes(1);
    expect(useUiStore.getState().isDragging).toBe(false);
    // The lift's own work (previews, markers) is torn down by the cancel, not
    // left waiting for a release that may never come.
    expect(onCancel).toHaveBeenCalledOnce();
    expect(onRelease).not.toHaveBeenCalled();
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 0, y: -90 })));
    expect(commitPlay).not.toHaveBeenCalled();
  });

  it("does not release a hold that another surface owns when it unmounts", () => {
    setup();
    // Another card's gesture owns the shared hold.
    act(() => useUiStore.getState().acquireCardGestureHold("neighbour", { hidesPreview: true }));
    cleanup();
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);
    expect(useUiStore.getState().isDragging).toBe(true);
    act(() => useUiStore.getState().releaseCardGestureHold("neighbour"));
  });

  it("keeps a neighbour's live hold when a refused submission settles", async () => {
    const settlement = deferred<{ status: "refused"; error: unknown }>();
    const first = setup({ outcome: () => settlement.promise });
    const second = setup();
    act(() => first.result.current.surface.onDragStart(pointerEvent("pointerdown", 1), pan({ x: 0, y: 0 })));
    act(() => first.result.current.surface.onDrag(pointerEvent("pointermove", 1), pan({ x: 0, y: -90 })));
    act(() => first.result.current.surface.onDragEnd(pointerEvent("pointerup", 1), pan({ x: 0, y: -90 })));
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);

    act(() => second.result.current.surface.onDragStart(pointerEvent("pointerdown", 2), pan({ x: 0, y: 0 })));
    act(() => second.result.current.surface.onDrag(pointerEvent("pointermove", 2), pan({ x: 0, y: -90 })));
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);

    await act(async () => {
      settlement.resolve({ status: "refused", error: new Error("nope") });
      await settlement.promise;
    });
    await vi.waitFor(() => expect(first.result.current.phase).toBe("Idle"));
    // The first card's return released only its own hold; the second card is
    // still lifted and still keeps auto-pass from firing.
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);
    expect(useUiStore.getState().isDragging).toBe(true);

    act(() => second.result.current.surface.onDragEnd(pointerEvent("pointerup", 2), pan({ x: 0, y: -90 })));
    await vi.waitFor(() => expect(isCardGestureHeld(useUiStore.getState())).toBe(false));
  });

  it("keeps the first surface's hold when a second surface ends", () => {
    const first = setup();
    const second = setup();
    act(() => first.result.current.surface.onDragStart(pointerEvent("pointerdown", 3), pan({ x: 0, y: 0 })));
    act(() => first.result.current.surface.onDrag(pointerEvent("pointermove", 3), pan({ x: 0, y: -90 })));
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);

    act(() => second.result.current.surface.onDragStart(pointerEvent("pointerdown", 4), pan({ x: 0, y: 0 })));
    act(() => second.result.current.surface.onDrag(pointerEvent("pointermove", 4), pan({ x: 90, y: -10 })));
    act(() => second.result.current.surface.onDragEnd(pointerEvent("pointerup", 4), pan({ x: 90, y: -10 })));

    // The second card returned to rest; the first card's lift still owns the
    // auto-pass hold and the preview suppression.
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);
    expect(useUiStore.getState().isDragging).toBe(true);
  });

  it("cancels a lift when an overlay appears, and the release sends nothing", () => {
    const { result, rerender, commitPlay } = setup();
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    rerender({ disabled: true });
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 0, y: -200 })));
    expect(commitPlay).not.toHaveBeenCalled();
  });

  it("cancels a lift when an undo begins", () => {
    const { result, commitPlay } = setup();
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => useGameStore.setState({ pendingUndoId: 7 }));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 0, y: -200 })));
    expect(commitPlay).not.toHaveBeenCalled();
  });

  it("swallows exactly one click after a moved drag", () => {
    const { result } = setup();
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 0, y: -10 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 0, y: -10 })));
    expect(clickWasBlocked(result.current.surface.onClickCapture)).toBe(true);
    expect(clickWasBlocked(result.current.surface.onClickCapture)).toBe(false);
  });

  it("does not swallow the next real click after a pointercancel", () => {
    const { result } = setup();
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 0, y: -80 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointercancel"), pan({ x: 0, y: -80 })));
    // No compatibility click follows a cancel, so the guard must not stay armed.
    expect(clickWasBlocked(result.current.surface.onClickCapture)).toBe(false);
  });

  it("does not re-arm the guard when the click beats Framer's deferred drag end", () => {
    const { result } = setup();
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 0, y: -80 })));
    // The browser's click lands before Framer dispatches `onDragEnd`.
    expect(clickWasBlocked(result.current.surface.onClickCapture)).toBe(true);
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 0, y: -80 })));
    // The next deliberate click must reach the card, not be eaten by a re-arm.
    expect(clickWasBlocked(result.current.surface.onClickCapture)).toBe(false);
  });

  it("clears an unconsumed guard on a fresh pointerdown", () => {
    const { result } = setup();
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown", 1), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove", 1), pan({ x: 0, y: -80 })));
    // Browsers can deliver no click after pointerup when the targets differ.
    // A normal moved release leaves the guard armed, unlike pointercancel.
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup", 1), pan({ x: 0, y: -80 })));
    act(() => {
      window.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, pointerId: 9, isPrimary: true, button: 0 }));
    });
    expect(clickWasBlocked(result.current.surface.onClickCapture)).toBe(false);
  });

  it("ends a Motion pan before the drag threshold and blocks that press, not the next tap", () => {
    const { result, onCancel, commitPlay } = setup();
    act(() => result.current.surface.onPointerDownCapture(press()));
    act(() => window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 2, isPrimary: false })));
    expect(animation.drag.cancel).toHaveBeenCalledOnce();
    expect(onCancel).not.toHaveBeenCalled(); // This press never lifted the card.
    act(() => window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 1 })));
    expect(clickWasBlocked(result.current.surface.onClickCapture, 0)).toBe(false);
    expect(clickWasBlocked(result.current.surface.onClickCapture, 1, 2)).toBe(false);
    expect(clickWasBlocked(result.current.surface.onClickCapture, 1, 1)).toBe(true);

    // The browser can count the blocked click as the first half of a double
    // click. The second tap itself is still available, but not the double.
    act(() => window.dispatchEvent(new PointerEvent("pointerdown", { pointerId: 3, isPrimary: true, button: 0 })));
    expect(clickWasBlocked(result.current.surface.onClickCapture, 2)).toBe(false);
    expect(clickWasBlocked(result.current.surface.onDoubleClickCapture, 2)).toBe(true);
    expect(commitPlay).not.toHaveBeenCalled();
  });

  it("resumes the return on a plain press even if the stopped spring resolves late", async () => {
    const stoppedSpring = deferred<undefined>();
    const resumedSpring = deferred<undefined>();
    const stop = vi.fn();
    animation.animate.mockReturnValueOnce(Object.assign(stoppedSpring.promise, { stop }))
      .mockReturnValueOnce(resumedSpring.promise);
    const { result } = setup();
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove"), pan({ x: 110, y: 0 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup"), pan({ x: 110, y: 0 })));
    act(() => result.current.surface.onPointerDownCapture(press(2)));
    expect(stop).toHaveBeenCalledOnce();
    act(() => window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 2 })));
    expect(animation.animate).toHaveBeenNthCalledWith(2, animation.scope.current, { x: 0, y: 0 }, expect.anything());
    stoppedSpring.resolve(undefined);
    await flush();
    expect(result.current.phase).toBe("Cancelled");
    resumedSpring.resolve(undefined);
    await flush();
    expect(result.current.phase).toBe("Idle");
  });

  it("cancels the lift's work on unmount, not just its auto-pass hold", () => {
    const { result, onCancel, onRelease, unmount } = setup();
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown"), pan({ x: 0, y: 0 })));
    expect(isCardGestureHeld(useUiStore.getState())).toBe(true);
    unmount();
    expect(onCancel).toHaveBeenCalledOnce();
    expect(onRelease).not.toHaveBeenCalled();
    expect(isCardGestureHeld(useUiStore.getState())).toBe(false);
  });

  // The same hook instance: one card dragged again while its earlier gesture is
  // still in flight. Only the newest pointer may own the phase, the pose, the
  // callbacks and the cancel state.

  it("keeps a newer drag when the older submission is refused late", async () => {
    const first = deferred<DispatchOutcome>();
    const { result, commitPlay } = setup({ outcome: () => first.promise });

    // Gesture one submits and parks in Releasing.
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown", 1), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove", 1), pan({ x: 0, y: -90 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup", 1), pan({ x: 0, y: -90 })));
    expect(commitPlay).toHaveBeenCalledTimes(1);
    expect(result.current.phase).toBe("Releasing");

    // The same card lifts again while that submission is still in flight.
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown", 2), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove", 2), pan({ x: 0, y: -90 })));
    expect(result.current.phase).toBe("Armed");

    // The older refusal arrives: it may not pull this card home or end it.
    await act(async () => {
      first.resolve({ status: "refused", error: new Error("nope") });
      await first.promise;
    });
    await flush();
    expect(result.current.phase).toBe("Armed");
    expect(result.current.refusing).toBe(false);
    expect(animation.animate).not.toHaveBeenCalled();
    expect(useUiStore.getState().isDragging).toBe(true);

    // The newer gesture still owns its own return.
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup", 2), pan({ x: 0, y: -10 })));
    expect(animation.animate).toHaveBeenCalledTimes(1);
    await flush();
    expect(result.current.phase).toBe("Idle");
    expect(useUiStore.getState().isDragging).toBe(false);
    expect(commitPlay).toHaveBeenCalledTimes(1);
  });

  it("keeps a newer drag when an older return animation completes", async () => {
    const settled = deferred<void>();
    const stop = vi.fn();
    animation.animate.mockImplementationOnce(
      () => Object.assign(settled.promise, { stop }) as unknown as Promise<undefined>,
    );
    const { result, commitPlay } = setup();

    // Gesture one returns home; its spring is still running.
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown", 1), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove", 1), pan({ x: 0, y: -10 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup", 1), pan({ x: 0, y: -10 })));
    expect(animation.animate).toHaveBeenCalledTimes(1);

    // A newer drag takes the card while that return is mid-flight.
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown", 2), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove", 2), pan({ x: 0, y: -90 })));
    expect(result.current.phase).toBe("Armed");
    // The old spring is stopped, not left to drag the new pose home.
    expect(stop).toHaveBeenCalledTimes(1);

    // The old spring finishing must not settle or end the newer gesture.
    await act(async () => {
      settled.resolve();
      await settled.promise;
    });
    await flush();
    expect(result.current.phase).toBe("Armed");
    expect(useUiStore.getState().isDragging).toBe(true);

    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup", 2), pan({ x: 0, y: -90 })));
    expect(commitPlay).toHaveBeenCalledTimes(1);
    await flush();
    expect(result.current.phase).toBe("Idle");
    expect(useUiStore.getState().isDragging).toBe(false);
  });

  it("cancels a newer drag when its prompt is replaced during an older submission", async () => {
    const first = deferred<DispatchOutcome>();
    const { result, commitPlay, onCancel } = setup({ outcome: () => first.promise });

    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown", 1), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove", 1), pan({ x: 0, y: -90 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup", 1), pan({ x: 0, y: -90 })));

    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown", 2), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove", 2), pan({ x: 0, y: -90 })));
    expect(result.current.phase).toBe("Armed");

    // Any update may replace the prompt while the older submission is pending.
    act(() => useGameStore.setState({ waitingFor: { type: "GameOver", data: { winner: 0 } } }));
    expect(onCancel).toHaveBeenCalledTimes(1);

    // Releasing above the boundary sends nothing against the new prompt.
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup", 2), pan({ x: 0, y: -90 })));
    expect(commitPlay).toHaveBeenCalledTimes(1);

    await act(async () => {
      first.resolve({ status: "applied" });
      await first.promise;
    });
    await flush();
    expect(result.current.phase).toBe("Idle");
    expect(useUiStore.getState().isDragging).toBe(false);
  });

  it("lets a second finger cancel a newer drag while the older submission is pending", async () => {
    const first = deferred<DispatchOutcome>();
    const { result, commitPlay, onCancel } = setup({ outcome: () => first.promise });

    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown", 1), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove", 1), pan({ x: 0, y: -90 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup", 1), pan({ x: 0, y: -90 })));
    expect(commitPlay).toHaveBeenCalledTimes(1);

    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown", 2), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove", 2), pan({ x: 0, y: -90 })));
    expect(result.current.phase).toBe("Armed");

    // The second contact never reaches Framer's pan; it still takes the drag.
    act(() => {
      window.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, pointerId: 3, isPrimary: false }));
    });
    await vi.waitFor(() => expect(result.current.phase).toBe("Idle"));
    expect(onCancel).toHaveBeenCalledOnce();
    expect(animation.animate).toHaveBeenCalledTimes(1);
    // The older submission still holds auto-pass until its outcome arrives.
    expect(useUiStore.getState().isDragging).toBe(true);

    // The cancelled drag's release sends nothing.
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup", 2), pan({ x: 0, y: -90 })));
    expect(commitPlay).toHaveBeenCalledTimes(1);

    await act(async () => {
      first.resolve({ status: "applied" });
      await first.promise;
    });
    await flush();
    expect(useUiStore.getState().isDragging).toBe(false);
  });

  it("settles a second release of the same card on its own submission", async () => {
    const first = deferred<DispatchOutcome>();
    const { result, commitPlay } = setup({
      // `dispatch.ts` refuses a repeat of the same action against the same
      // prompt while a submission is in flight (`DispatchSupersededCause`
      // "duplicate"), so the second release gets `superseded` and comes home.
      outcome: (call) => (call === 1
        ? first.promise
        : Promise.resolve({ status: "superseded", cause: "duplicate" } as const)),
    });

    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown", 1), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove", 1), pan({ x: 0, y: -90 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup", 1), pan({ x: 0, y: -90 })));
    expect(commitPlay).toHaveBeenCalledTimes(1);

    // A second release of the same card while the first is still deciding.
    act(() => result.current.surface.onDragStart(pointerEvent("pointerdown", 2), pan({ x: 0, y: 0 })));
    act(() => result.current.surface.onDrag(pointerEvent("pointermove", 2), pan({ x: 0, y: -90 })));
    act(() => result.current.surface.onDragEnd(pointerEvent("pointerup", 2), pan({ x: 0, y: -90 })));
    expect(commitPlay).toHaveBeenCalledTimes(2);
    await vi.waitFor(() => expect(result.current.phase).toBe("Idle"));
    // The duplicate never played, so only its own return ran.
    expect(animation.animate).toHaveBeenCalledTimes(1);
    // The first submission still holds auto-pass until its outcome arrives.
    expect(useUiStore.getState().isDragging).toBe(true);

    await act(async () => {
      first.resolve({ status: "applied" });
      await first.promise;
    });
    await flush();
    expect(useUiStore.getState().isDragging).toBe(false);
  });
});
