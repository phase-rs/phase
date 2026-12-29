import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, EngineSnapshot, GameAction, GameEvent, GameState, LocalMutationResult, Zone } from "../../adapter/types.ts";
import { nextSnapshotSeq } from "../../adapter/types.ts";
import { director } from "../../animation/director.ts";
import { cancelPresentationTails } from "../../animation/presentationTail.ts";
import {
  getRegenerationRingsSnapshot,
  resetRegenerationRings,
  subscribeRegenerationRings,
} from "../../animation/regenerationRings.ts";
import { AnimationOverlay } from "../../components/animation/AnimationOverlay.tsx";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { getLocalGameBinding, submitLocalMutation, useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { buildEngineAdapterMock, mockLocalPosition } from "../../test/factories/engineAdapterFactory.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildLegalActionsResult } from "../../test/factories/gameStateFactory.ts";
import { groupByName } from "../../viewmodel/battlefieldProps.ts";
import { abandonPendingDispatches, dispatchAction, dispatchActionWithOutcome, processRemoteUpdate, type DispatchOutcome } from "../dispatch.ts";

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
vi.mock("../../services/gamePersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/gamePersistence")>(),
  loadCheckpoints: vi.fn().mockResolvedValue([]),
  saveCheckpoints: vi.fn().mockResolvedValue(undefined),
  saveOwnedLocalGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGameStrict: vi.fn().mockResolvedValue(undefined),
}));

const BOA = 100;
const BEAR = 101;
const CHIP = "↻ Regenerated";
const containerRef = { current: null } as RefObject<HTMLDivElement | null>;
const PASS: GameAction = { type: "PassPriority" };
const REGENERATED = (objectId: number): GameEvent => ({ type: "Regenerated", data: { object_id: objectId } });
const move = (from: Zone, to: Zone): GameEvent => ({ type: "ZoneChanged", data: { object_id: BOA, from, to } });
const leave = move("Battlefield", "Exile");
const returnToBoard = move("Exile", "Battlefield");

/** Each card's printed cost and stats. */
const PRINTED = {
  [BOA]: { name: "River Boa", card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Snake"] }, power: 2, toughness: 1, mana_cost: { type: "Cost" as const, shards: ["Green" as const], generic: 1 } },
  [BEAR]: { name: "Grizzly Bears", card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] }, power: 2, toughness: 2, mana_cost: { type: "Cost" as const, shards: ["Green" as const], generic: 1 } },
};

function permanent(id: number, tapped: boolean) {
  const printed = PRINTED[id === BOA ? BOA : BEAR];
  return buildGameObject({
    ...printed, base_power: printed.power, base_toughness: printed.toughness,
    id, card_id: id, zone: "Battlefield",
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

async function deliver(post: GameState, events: GameEvent[], seq = nextSnapshotSeq()): Promise<void> {
  await act(async () => {
    await processRemoteUpdate({
      state: post,
      legalResult: buildLegalActionsResult(),
      seq,
    }, events, []);
  });
}

/** An owned local game whose next `mutateLocal` completes with `events` and publishes the `post` board. */
async function ownedLocalMutationGame(gameId: string, pre: GameState, post: GameState, events: GameEvent[]) {
  useGameStore.getState().reset();
  const before = mockLocalPosition(pre);
  const after = mockLocalPosition(post);
  const mutateLocal = vi.fn<NonNullable<EngineAdapter["mutateLocal"]>>();
  const adapter = buildEngineAdapterMock(pre, {
    mutateLocal,
    captureLocalCheckpoint: vi.fn().mockResolvedValue({ kind: "captured", context: after, state: { state: post } }),
    resumeLocalGame: vi.fn().mockImplementation(async () => ({
      kind: "installed",
      result: {
        snapshot: await adapter.getSnapshot(),
        presentation: { outcome: "noop", automatedResolutionCount: 0, omittedEventCount: 0, logEntries: [] },
        eligible: [], persistence: { kind: "skipped" },
      },
    })),
  });
  useGameStore.setState({ gameMode: "ai" });
  await expect(useGameStore.getState().resumeGame(gameId, adapter, { state: pre })).resolves.toBe("installed");
  adapter.getState.mockResolvedValue(post);
  const pair = await adapter.getSnapshot();
  const receipt: LocalMutationResult = {
    kind: "completed", before, after,
    outcome: { status: "applied", result: { events, log_entries: [] } },
    pair: { kind: "read", snapshot: pair },
  };
  mutateLocal.mockImplementationOnce(async (_request, admission) => {
    admission.posted();
    admission.settled(receipt);
    return receipt;
  });
  return { adapter, pair, receipt };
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
    mountCard(BEAR, 600);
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

  it("starts after the typed local mutation commits its board, not inside the commit", async () => {
    const pre = board(true, BOA);
    const post = { ...pre, turn_number: 2 };
    const { pair } = await ownedLocalMutationGame("regen-local-mutation-applied", pre, post, [REGENERATED(BOA)]);
    mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);
    let atCommit: number | undefined;
    const unsubscribe = useGameStore.subscribe((state) => {
      if (state.gameState === pair.state) atCommit = getRegenerationRingsSnapshot().length;
    });

    try {
      await act(async () => {
        expect(await dispatchActionWithOutcome(PASS, 0)).toEqual({ status: "applied" });
      });
      unsubscribe();

      expect(atCommit, "no ring starts inside the commit notification").toBe(0);
      expect(getRegenerationRingsSnapshot().map((cue) => cue.objectId)).toEqual([BOA]);
      await advanceFrames(64);
      expect(rings()).toHaveLength(1);
    } finally {
      unsubscribe();
    }
  });

  it("starts no ring when the typed local mutation's pair loses the revision gate", async () => {
    const pre = board(true, BOA);
    const post = { ...pre, turn_number: 2 };
    const { adapter, pair } = await ownedLocalMutationGame("regen-local-mutation-stale", pre, post, [REGENERATED(BOA)]);
    // The fallback read returns the same stale pair; no newer board waits behind it.
    adapter.getSnapshot.mockResolvedValue(pair);
    // A newer revision already owns the store when the action's board arrives.
    useGameStore.getState().commitEngineSnapshot({
      state: pre, localPosition: mockLocalPosition(pre), legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq(),
    });
    const newerSeq = useGameStore.getState().lastCommittedSeq;
    expect(newerSeq).toBeGreaterThan(pair.seq);
    mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);

    let outcome: DispatchOutcome | undefined;
    await act(async () => {
      outcome = await dispatchActionWithOutcome(PASS, 0);
    });
    await advanceFrames(64);

    expect(outcome).toEqual({ status: "superseded", cause: "stale-commit" });
    expect(useGameStore.getState().lastCommittedSeq).toBe(newerSeq);
    expect(useGameStore.getState().gameState).toBe(pre);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
    expect(rings()).toEqual([]);
  });

  // The engine took the action but its pair was unreadable: the store publishes the retried read.
  type Answer = (read: EngineSnapshot, post: GameState, adapter: ReturnType<typeof buildEngineAdapterMock>)
    => EngineSnapshot | Promise<EngineSnapshot>;
  it.each<[string, Answer, number, boolean?]>([
    ["starts one ring when the retried read shows the action's board", (read) => read, 1],
    ["starts no ring when the action's retried board shows the returned Boa", (read) => read, 0, true],
    ["starts no ring when the retried read is refused", (read) => ({ ...read, localPosition: undefined }), 0],
    ["starts no ring when the retried read is at a position no receipt reaches", (read, post) => ({
      ...read, localPosition: mockLocalPosition({ ...post, turn_number: post.turn_number + 1 }),
    }), 0],
    // A second action was taken before the board was read: the store accepts that later board.
    ["starts no ring when the retried read shows a later action's board", async (read, post, adapter) => {
      const later = { ...post, turn_number: post.turn_number + 1 };
      const second: LocalMutationResult = {
        kind: "completed", before: mockLocalPosition(post), after: mockLocalPosition(later),
        outcome: { status: "applied", result: { events: [], log_entries: [] } },
        pair: { kind: "failed", message: "pair unreadable" },
      };
      vi.mocked(adapter.mutateLocal!).mockImplementationOnce(async (_request, admission) => {
        admission.posted();
        admission.settled(second);
        return second;
      });
      await submitLocalMutation(getLocalGameBinding()!, { kind: "action", actor: 0, action: PASS });
      return { ...read, state: later, localPosition: mockLocalPosition(later) };
    }, 0],
  ])("%s", async (name, answer, count, blink) => {
    const pre = board(true, BOA);
    const post = {
      ...pre, turn_number: 2,
      objects: blink ? buildObjectMap({ ...permanent(BOA, false), incarnation: 2 }) : pre.objects,
    };
    const events = blink ? [REGENERATED(BOA), leave, returnToBoard] : [REGENERATED(BOA)];
    const { adapter, receipt } = await ownedLocalMutationGame(`regen-retry-${name}`, pre, post, events);
    (receipt as { pair: unknown }).pair = { kind: "failed", message: "pair unreadable" };
    const read = adapter.getSnapshot.getMockImplementation()!;
    let answered: EngineSnapshot | undefined;
    adapter.getSnapshot.mockImplementation(async () => (answered ??= await answer(await read(), post, adapter)));
    mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);

    let outcome: DispatchOutcome | undefined;
    await act(async () => { outcome = await dispatchActionWithOutcome(PASS, 0); });
    await advanceFrames(64);

    if (name.endsWith("later action's board")) {
      // The later board is on screen, so only the superseded ring is missing.
      expect(useGameStore.getState().localPosition).toEqual(answered!.localPosition);
      expect(outcome).toEqual({ status: "superseded", cause: "stale-commit" });
    }
    if (blink) {
      expect(outcome).toEqual({ status: "applied" });
      expect(useGameStore.getState().gameState?.objects[BOA].incarnation).toBe(2);
    }
    expect(getRegenerationRingsSnapshot()).toHaveLength(count);
    expect(rings()).toHaveLength(count);
  });

  it("cues a regeneration that follows the Boa's return in the same remote batch", async () => {
    vi.spyOn(director, "play").mockResolvedValue(undefined);
    const post = { ...board(true, BOA), objects: buildObjectMap({ ...permanent(BOA, true), incarnation: 2 }) };
    useGameStore.setState({ gameState: board(false, BOA), waitingFor: post.waiting_for });
    mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);
    await deliver(post, [REGENERATED(BOA), leave, returnToBoard, REGENERATED(BOA)]);
    await advanceFrames(64);
    expect(getRegenerationRingsSnapshot()).toEqual([expect.objectContaining({ objectId: BOA, incarnation: 2 })]);
    expect(rings()).toHaveLength(1);
  });

  it("drops an animated batch's pending cue when navigation abandons dispatch", async () => {
    const pre = board(false, BOA);
    const post = board(true, BOA);
    useGameStore.setState({ gameState: pre, waitingFor: pre.waiting_for });
    let finish!: () => void;
    const play = vi.spyOn(director, "play").mockImplementation(() => new Promise<void>((resolve) => { finish = resolve; }));
    const update = processRemoteUpdate({ state: post, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq() }, [
      { type: "LifeChanged", data: { player_id: 1, amount: -1 } }, REGENERATED(BOA),
    ]);
    expect(play).toHaveBeenCalledOnce();
    abandonPendingDispatches();
    finish();
    await update;
    expect(useGameStore.getState().gameState).toBe(pre);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
  });

  it("lets the valid cue draw when the first ring's pile member changes incarnation", async () => {
    vi.spyOn(director, "play").mockResolvedValue(undefined);
    const otherBoaId = 102;
    const boa = { ...permanent(BOA, true), has_summoning_sickness: true };
    const otherBoa = { ...boa, id: otherBoaId, card_id: otherBoaId };
    // The first Boa returns tapped, so both Boas still share the same collapsed surface.
    const returnedBoa = { ...boa, incarnation: 2 };
    const pre = { ...board(true, otherBoaId, BOA), objects: buildObjectMap(otherBoa, boa) };
    const post = { ...pre, objects: buildObjectMap(otherBoa, returnedBoa) };
    for (const state of [pre, post]) {
      const members = state.battlefield.map((id) => state.objects[id]);
      const groups = groupByName(members, undefined, undefined, state.derived?.counter_display, false);
      expect(groups.map((group) => group.ids)).toEqual([[otherBoaId, BOA]]);
    }
    useGameStore.setState({ gameState: pre, waitingFor: pre.waiting_for });
    mountCard(otherBoaId).card.setAttribute("data-grouped-ids", pre.battlefield.join(" "));
    render(<AnimationOverlay containerRef={containerRef} />);
    await deliver(pre, [REGENERATED(BOA), REGENERATED(otherBoaId)]);
    await advanceFrames(64);
    expect(rings()).toHaveLength(1);
    const originalRing = rings()[0];

    await deliver(post, [leave, returnToBoard]);
    await advanceFrames(64);
    expect(rings()).toHaveLength(1);
    expect(rings()[0]).not.toBe(originalRing);
  });

  it("ends an active ring across separate leave and return updates", async () => {
    vi.spyOn(director, "play").mockResolvedValue(undefined);
    const pre = board(true, BOA);
    useGameStore.setState({ gameState: pre, waitingFor: pre.waiting_for });
    mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);
    await deliver(pre, [REGENERATED(BOA)]);
    await advanceFrames(64);
    expect(rings()).toHaveLength(1);

    const exiled = { ...pre, battlefield: [], objects: buildObjectMap({ ...permanent(BOA, false), zone: "Exile", incarnation: 1 }) };
    await deliver(exiled, [leave]);
    await advanceFrames(64);
    expect(rings()).toEqual([]);
    const returned = { ...pre, objects: buildObjectMap({ ...permanent(BOA, false), incarnation: 2 }) };
    await deliver(returned, [returnToBoard]);
    await advanceFrames(64);
    expect(rings()).toEqual([]);
  });

  it("retains regeneration in history without starting a cue for merged catch-up", async () => {
    const pre = board(false, BOA);
    const post = board(true, BOA);
    const regenerated = REGENERATED(BOA);
    useGameStore.setState({ gameState: pre, waitingFor: pre.waiting_for });
    const commit = vi.spyOn(useGameStore.getState(), "commitEngineSnapshot");
    const heard = vi.fn();
    const unsubscribe = subscribeRegenerationRings(heard);
    const queue = (state: GameState, events: GameEvent[]) => processRemoteUpdate({
      state, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq(),
    }, events, []);
    try {
      const calls = Array.from({ length: 5 }, () => queue(pre, [{ type: "LifeChanged", data: { player_id: 1, amount: -1 } }]));
      calls.push(queue(post, [regenerated]));
      await vi.runAllTimersAsync();
      await Promise.all(calls);
      expect(commit).toHaveBeenCalledTimes(5);
      expect(useGameStore.getState().gameState).toBe(post);
      expect(useGameStore.getState().eventHistory).toContainEqual(regenerated);
      expect(heard).not.toHaveBeenCalled();
    } finally {
      unsubscribe();
    }
  });

  it.each<[string, (row: HTMLElement) => void]>([
    ["a creature row that scrolls", (row) => {
      row.setAttribute("data-battlefield-row", "creatures");
      row.style.overflowY = "auto";
    }],
    ["the opponents' scrolling rows", (row) => row.setAttribute("data-opponent-rows-scroller", "")],
  ])("draws no ring round a card scrolled out of %s, and draws once it shows", async (_name, mark) => {
    useGameStore.setState({ gameState: board(true, BOA), waitingFor: buildGameState().waiting_for, lastCommittedSeq: 0 });
    const mounted = mountCard(BOA);
    const row = document.createElement("div");
    mark(row);
    row.getBoundingClientRect = () => new DOMRect(380, 320, 200, 100);
    document.body.appendChild(row);
    row.appendChild(mounted.card);
    render(<AnimationOverlay containerRef={containerRef} />);

    await deliver(board(true, BOA), [REGENERATED(BOA)]);
    await advanceFrames(64);
    expect(getRegenerationRingsSnapshot()).toHaveLength(1);
    expect(rings()).toEqual([]);

    mounted.move(400, 330);
    await advanceFrames(64);
    expect(rings()).toHaveLength(1);
  });

  it("hides the word while the card is painted too narrow for it", async () => {
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
      return this.hasAttribute("data-regeneration-chip") ? 90 : 0;
    });
    useGameStore.setState({ gameState: board(true, BOA), waitingFor: buildGameState().waiting_for, lastCommittedSeq: 0 });
    const { card } = mountCard(BOA, 400, 200, 107, 150);
    render(<AnimationOverlay containerRef={containerRef} />);
    await deliver(board(true, BOA), [REGENERATED(BOA)]);
    await advanceFrames(64);
    const word = () => rings()[0]!.querySelector<HTMLElement>("[data-regeneration-chip]")!.style.display;
    expect(word()).toBe("");

    card.style.transform = "scale(0.7)";
    await advanceFrames(32);
    expect(word()).toBe("none");

    card.style.transform = "";
    await advanceFrames(32);
    expect(word()).toBe("");
  });

  it("draws nothing around a veiled card, and draws once it shows again", async () => {
    const pre = board(true, BOA);
    useGameStore.setState({ gameState: pre, waitingFor: pre.waiting_for });
    mountCard(BOA);
    const card = document.querySelector<HTMLElement>(`[data-permanent-card="${BOA}"]`)!;
    card.style.visibility = "hidden";
    render(<AnimationOverlay containerRef={containerRef} />);

    await deliver(board(true, BOA), [REGENERATED(BOA)]);
    await advanceFrames(64);
    expect(rings()).toEqual([]);

    card.style.visibility = "";
    await advanceFrames(64);
    expect(rings()).toHaveLength(1);
  });

  it("starts no ring when a remote snapshot loses the revision gate", async () => {
    const pre = board(true, BOA);
    const post = board(true, BOA);
    const staleSeq = nextSnapshotSeq();
    const newerSeq = nextSnapshotSeq();
    useGameStore.setState({ gameState: pre, waitingFor: pre.waiting_for, lastCommittedSeq: staleSeq });
    useGameStore.getState().commitEngineSnapshot({ state: pre, legalResult: buildLegalActionsResult(), seq: newerSeq });
    mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);

    await deliver(post, [REGENERATED(BOA)], staleSeq);
    await advanceFrames(64);

    expect(useGameStore.getState().lastCommittedSeq).toBe(newerSeq);
    expect(useGameStore.getState().gameState).toBe(pre);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
    expect(rings()).toEqual([]);
  });

  it("starts no ring when a submitted action's snapshot loses the revision gate", async () => {
    const pre = board(true, BOA);
    const post = board(true, BOA);
    const staleSeq = nextSnapshotSeq();
    const newerSeq = nextSnapshotSeq();
    const adapter = buildEngineAdapterMock(pre, {
      submitAction: vi.fn().mockResolvedValue({ events: [REGENERATED(BOA)] }),
      getSnapshot: vi.fn().mockResolvedValue({
        state: post, legalResult: buildLegalActionsResult(), seq: staleSeq,
      }),
    });
    useGameStore.setState({
      adapter, gameState: pre, waitingFor: pre.waiting_for, gameMode: "ai", aiSeatIds: [], lastCommittedSeq: staleSeq,
    });
    useGameStore.getState().commitEngineSnapshot({ state: pre, legalResult: buildLegalActionsResult(), seq: newerSeq });
    mountCard(BOA);
    render(<AnimationOverlay containerRef={containerRef} />);

    let outcome: DispatchOutcome | undefined;
    await act(async () => {
      outcome = await dispatchActionWithOutcome(PASS, 0);
    });
    await advanceFrames(64);

    expect(outcome).toEqual({ status: "superseded", cause: "stale-commit" });
    expect(useGameStore.getState().lastCommittedSeq).toBe(newerSeq);
    expect(useGameStore.getState().gameState).toBe(pre);
    expect(getRegenerationRingsSnapshot()).toEqual([]);
    expect(rings()).toEqual([]);
  });

  it("circles the card in an open drawer rather than its twin on the board, above the drawer", async () => {
    useGameStore.setState({ gameState: board(true, BOA), waitingFor: buildGameState().waiting_for, lastCommittedSeq: 0 });
    // The row keeps its card on the board while the drawer shows it again.
    mountCard(BOA);
    const drawer = document.createElement("div");
    drawer.setAttribute("data-battlefield-drawer", "right");
    document.body.appendChild(drawer);
    // The drawer's scroll box starts part way down the card.
    const scroller = document.createElement("div");
    scroller.setAttribute("data-card-swing-clip", "");
    scroller.getBoundingClientRect = () => new DOMRect(850, 230, 150, 300);
    drawer.appendChild(scroller);
    scroller.appendChild(mountCard(BOA, 900, 200).card);
    render(<AnimationOverlay containerRef={containerRef} />);

    await deliver(board(true, BOA), [REGENERATED(BOA)]);
    await advanceFrames(64);

    expect(rings()).toHaveLength(1);
    expect(Number.parseFloat(rings()[0].style.left)).toBeGreaterThan(800);
    // Over the drawer (58), under the damage numbers (60).
    expect(Number(rings()[0].parentElement!.style.zIndex)).toBe(59);
    expect(rings()[0].parentElement!.style.clipPath)
      .toBe(`inset(230px ${window.innerWidth - 1000}px ${window.innerHeight - 530}px 850px)`);
    await act(async () => { drawer.remove(); });
    await advanceFrames(32);
    expect(Number.parseFloat(rings()[0].style.left)).toBeLessThan(500);
    expect(Number(rings()[0].parentElement!.style.zIndex)).toBe(56);
    expect(rings()[0].parentElement!.style.clipPath).toBe("");
  });

  // [case, card layout width, height, how the card stands, the word's display]
  it.each<[string, number, number, (card: HTMLElement) => void, string]>([
    ["leaves the word off a card it does not fit", 63, 150, () => {}, "none"],
    ["shows the word on a card with room on both sides of it", 107, 150, () => {}, ""],
    ["judges a quarter-turned card by the width it then has", 107, 80,
      (card) => { card.style.transform = "rotate(90deg)"; }, "none"],
    ["judges a shrunk card by the size it is painted", 107, 150,
      (card) => { card.style.transform = "scale(0.7)"; }, "none"],
    ["judges a card in a zoomed seat by its zoomed size", 110, 150, (card) => {
      const seat = document.createElement("div");
      seat.style.zoom = "0.8";
      document.body.appendChild(seat);
      seat.appendChild(card);
    }, "none"],
  ])("%s", async (_name, width, height, stand, display) => {
    // The word as laid out is 90 px wide; happy-dom measures nothing itself.
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
      return this.hasAttribute("data-regeneration-chip") ? 90 : 0;
    });
    useGameStore.setState({ gameState: board(true, BOA), waitingFor: buildGameState().waiting_for, lastCommittedSeq: 0 });
    stand(mountCard(BOA, 400, 200, width, height).card);
    render(<AnimationOverlay containerRef={containerRef} />);

    await deliver(board(true, BOA), [REGENERATED(BOA)]);
    await advanceFrames(64);

    expect(rings()).toHaveLength(1);
    expect(rings()[0]!.querySelector<HTMLElement>("[data-regeneration-chip]")!.style.display).toBe(display);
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
    expect(getRegenerationRingsSnapshot()).toEqual([]);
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
    // Takes no clicks, so whatever lies under the ring stays usable.
    expect(ring.parentElement!.style.pointerEvents).toBe("none");
    for (const part of [ring, ...ring.querySelectorAll<HTMLElement>("*")]) {
      expect(["", "none"]).toContain(part.style?.pointerEvents ?? "");
    }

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
    const rect = ring.querySelector("rect")!;
    // The painted offset: a style set per frame would override the attribute.
    expect([rect.getAttribute("stroke-dashoffset"), rect.style.strokeDashoffset]).toEqual(["0", "0"]);
    expect(ring.querySelector("[data-regeneration-chip]")?.textContent).toBe(CHIP);
  });
});
