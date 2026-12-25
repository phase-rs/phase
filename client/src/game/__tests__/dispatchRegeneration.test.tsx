import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent, GameState } from "../../adapter/types.ts";
import { nextSnapshotSeq } from "../../adapter/types.ts";
import { cancelPresentationTails } from "../../animation/presentationTail.ts";
import {
  getRegenerationRingsSnapshot,
  resetRegenerationRings,
} from "../../animation/regenerationRings.ts";
import { AnimationOverlay } from "../../components/animation/AnimationOverlay.tsx";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildLegalActionsResult } from "../../test/factories/gameStateFactory.ts";
import { dispatchAction, processRemoteUpdate } from "../dispatch.ts";

const motion = vi.hoisted(() => ({ reduced: false }));
vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => motion.reduced,
}));
vi.mock("../../components/animation/MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../../components/animation/RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../../components/animation/ParticleCanvas.tsx", async () => {
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});

const BOA = 100;
const BEAR = 101;
const CHIP = "↻ Regenerated";
const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const PASS: GameAction = { type: "PassPriority" };
const REGENERATED = (objectId: number): GameEvent => ({ type: "Regenerated", data: { object_id: objectId } });

function permanent(id: number, tapped: boolean) {
  return buildGameObject({
    id, card_id: id, name: id === BOA ? "River Boa" : "Grizzly Bears", zone: "Battlefield",
    owner: 0, controller: 0, tapped, damage_marked: 0, display_visible_to_viewer: true,
  });
}

function board(tapped: boolean, ...ids: number[]): GameState {
  const objects = ids.map((id) => permanent(id, tapped));
  return buildGameState({
    objects: buildObjectMap(...objects),
    battlefield: ids,
    waiting_for: buildGameState().waiting_for,
  });
}

function pickedUp(id: number): GameState {
  const object = { ...permanent(id, true), zone: "Graveyard" as const };
  return buildGameState({
    objects: buildObjectMap(object),
    battlefield: [],
    waiting_for: buildGameState().waiting_for,
  });
}

function mountCard(id: number, left = 400, top = 200, width = 63, height = 88) {
  const card = document.createElement("div");
  card.setAttribute("data-permanent-card", String(id));
  Object.defineProperty(card, "offsetWidth", { configurable: true, value: width });
  Object.defineProperty(card, "offsetHeight", { configurable: true, value: height });
  let box = { left, top, width, height };
  card.getBoundingClientRect = () => new DOMRect(box.left, box.top, box.width, box.height);
  document.body.appendChild(card);
  return {
    card,
    move: (nextLeft: number, nextTop: number) => { box = { ...box, left: nextLeft, top: nextTop }; },
  };
}

async function deliver(post: GameState, events: GameEvent[]): Promise<void> {
  await act(async () => {
    await processRemoteUpdate({
      state: post,
      legalResult: buildLegalActionsResult(),
      seq: nextSnapshotSeq(),
    }, events, []);
  });
}

async function advanceFrames(ms: number): Promise<void> {
  await act(async () => { await vi.advanceTimersByTimeAsync(ms); });
}

function rings(): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>("[data-regeneration-ring]")];
}

function resetAll(): void {
  cleanup();
  cancelPresentationTails();
  resetRegenerationRings();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  document.body.replaceChildren();
  vi.clearAllTimers();
}

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
  resetAll();
  motion.reduced = false;
  usePreferencesStore.setState({
    cardAnimationStyle: "classic",
    vfxQuality: "minimal",
    animationSpeedMultiplier: 1,
  });
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1000 });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
});

afterEach(() => {
  resetAll();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("regeneration ring after a committed batch", () => {
  it("starts after commit, once per object, for a batch containing only Regenerated", async () => {
    useGameStore.setState({ gameState: board(true, BOA, BEAR), waitingFor: buildGameState().waiting_for, lastCommittedSeq: 0 });
    mountCard(BOA);
    mountCard(BEAR);
    render(<AnimationOverlay containerRef={containerRef} />);
    const post = board(true, BOA, BEAR);
    let atCommit: number | undefined;
    const unsubscribe = useGameStore.subscribe((state) => {
      if (state.gameState === post) atCommit = getRegenerationRingsSnapshot().length;
    });

    try {
      await deliver(post, [REGENERATED(BOA), REGENERATED(BEAR), REGENERATED(BOA)]);
      unsubscribe();

      expect(atCommit, "no ring starts inside the commit notification").toBe(0);
      expect(getRegenerationRingsSnapshot().map((cue) => cue.objectId)).toEqual([BOA, BEAR]);
      await advanceFrames(64);
      expect(rings()).toHaveLength(2);
      expect([...document.querySelectorAll("[data-regeneration-chip]")].map((node) => node.textContent))
        .toEqual([CHIP, CHIP]);
    } finally {
      unsubscribe();
    }
  });

  it("starts after the local dispatch commits its board too", async () => {
    const pre = board(true, BOA);
    const post = board(true, BOA);
    const adapter = buildEngineAdapterMock(pre, {
      submitAction: vi.fn().mockResolvedValue({ events: [REGENERATED(BOA)] }),
      getSnapshot: vi.fn().mockResolvedValue({
        state: post,
        legalResult: buildLegalActionsResult(),
        seq: nextSnapshotSeq(),
      }),
    });
    useGameStore.setState({
      adapter,
      gameState: pre,
      waitingFor: pre.waiting_for,
      gameMode: "ai",
      aiSeatIds: [],
      lastCommittedSeq: 0,
    });
    mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);
    let atCommit: number | undefined;
    const unsubscribe = useGameStore.subscribe((state) => {
      if (state.gameState === post) atCommit = getRegenerationRingsSnapshot().length;
    });

    try {
      await act(async () => { await dispatchAction(PASS, 0); });
      unsubscribe();

      expect(atCommit, "no ring starts inside the commit notification").toBe(0);
      expect(getRegenerationRingsSnapshot().map((cue) => cue.objectId)).toEqual([BOA]);
      await advanceFrames(64);
      expect(rings()).toHaveLength(1);
    } finally {
      unsubscribe();
    }
  });

  it("waits for the 220 ms card turn when the card was untapped before the batch", async () => {
    useGameStore.setState({ gameState: board(false, BOA), waitingFor: buildGameState().waiting_for, lastCommittedSeq: 0 });
    mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);

    await deliver(board(true, BOA), [REGENERATED(BOA)]);
    expect(getRegenerationRingsSnapshot()).toEqual([]);

    await advanceFrames(219);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
    await advanceFrames(1);
    expect(getRegenerationRingsSnapshot().map((cue) => cue.objectId)).toEqual([BOA]);
  });

  it("shows no ring at animation speed 0", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    useGameStore.setState({ gameState: board(true, BOA), waitingFor: buildGameState().waiting_for, lastCommittedSeq: 0 });
    mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);

    await deliver(board(true, BOA), [REGENERATED(BOA)]);
    await advanceFrames(64);

    expect(getRegenerationRingsSnapshot()).toEqual([]);
    expect(rings()).toEqual([]);
  });

  it("draws nothing when the card has no element on screen or left the battlefield", async () => {
    useGameStore.setState({ gameState: board(true, BOA), waitingFor: buildGameState().waiting_for, lastCommittedSeq: 0 });
    render(<AnimationOverlay containerRef={containerRef} />);

    await deliver(board(true, BOA), [REGENERATED(BOA)]);
    await advanceFrames(64);
    expect(getRegenerationRingsSnapshot()).toHaveLength(1);
    expect(rings()).toEqual([]);
    cleanup();

    useGameStore.setState({ gameState: board(true, BOA), waitingFor: buildGameState().waiting_for, lastCommittedSeq: 0 });
    resetRegenerationRings();
    mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);
    await deliver(pickedUp(BOA), [REGENERATED(BOA)]);
    await advanceFrames(64);
    expect(rings()).toEqual([]);
  });

  it("removes the ring when the batch's presentation tail is cancelled", async () => {
    useGameStore.setState({ gameState: board(true, BOA), waitingFor: buildGameState().waiting_for, lastCommittedSeq: 0 });
    mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);
    await deliver(board(true, BOA), [REGENERATED(BOA)]);
    await advanceFrames(64);
    expect(rings()).toHaveLength(1);

    act(() => { cancelPresentationTails(); });
    expect(getRegenerationRingsSnapshot()).toEqual([]);
    expect(rings()).toEqual([]);
  });

  it("removes the ring when the tab becomes hidden", async () => {
    useGameStore.setState({ gameState: board(true, BOA), waitingFor: buildGameState().waiting_for, lastCommittedSeq: 0 });
    mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);
    await deliver(board(true, BOA), [REGENERATED(BOA)]);
    await advanceFrames(64);
    expect(rings()).toHaveLength(1);

    const prior = Object.getOwnPropertyDescriptor(document, "hidden");
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    try {
      act(() => { document.dispatchEvent(new Event("visibilitychange")); });
      expect(getRegenerationRingsSnapshot()).toEqual([]);
      expect(rings()).toEqual([]);
    } finally {
      if (prior) Object.defineProperty(document, "hidden", prior);
      else Reflect.deleteProperty(document, "hidden");
    }
  });

  it("follows the card's pose every frame and wears the green ring and translated chip", async () => {
    useGameStore.setState({ gameState: board(true, BOA), waitingFor: buildGameState().waiting_for, lastCommittedSeq: 0 });
    const mounted = mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);
    await deliver(board(true, BOA), [REGENERATED(BOA)]);
    await advanceFrames(64);

    const ring = rings()[0]!;
    expect(ring.style.left).toBe("387px");
    expect(ring.style.top).toBe("187px");
    expect(ring.style.width).toBe("89px");
    expect(ring.style.height).toBe("114px");
    expect(ring.style.transform).toBe("rotate(0deg)");
    expect(ring.querySelector("rect")?.getAttribute("stroke")).toBe("#4ade80");
    expect(ring.querySelector("[data-regeneration-chip]")?.textContent).toBe(CHIP);

    mounted.move(500, 300);
    await advanceFrames(20);
    expect(rings()[0]!.style.left).toBe("487px");
    expect(rings()[0]!.style.top).toBe("287px");
  });

  it("uses a complete, still ring under reduced motion", async () => {
    motion.reduced = true;
    useGameStore.setState({ gameState: board(true, BOA), waitingFor: buildGameState().waiting_for, lastCommittedSeq: 0 });
    mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);
    await deliver(board(true, BOA), [REGENERATED(BOA)]);
    await advanceFrames(64);

    const ring = rings()[0]!;
    expect(ring.querySelector("rect")).toHaveAttribute("stroke-dashoffset", "0");
    expect(ring.querySelector("[data-regeneration-chip]")?.textContent).toBe(CHIP);
  });
});
