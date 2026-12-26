/**
 * Remote-update queue retention is limited (see `MAX_ANIMATED_BACKLOG` for its exception), and a backgrounded tab does not stall on timers.
 *
 * Observed: in a long multi-seat game, a hidden tab throttles `setTimeout` to
 * >= 1 s (about once a minute when intensively throttled) while the server
 * keeps pushing updates. Every update that arrived during an animation was
 * queued with its full engine snapshot, so the queue grew without bound until
 * the browser discarded the tab, and the board was minutes stale on return.
 * Hidden arrivals coalesce. Visible bursts keep up to four queued snapshots;
 * overflow merges into the tail and skips presentation of that catch-up batch.
 *
 * Commit counts show how many queue entries ran (each commits once); they are
 * not memory evidence. Snapshot retention is checked directly by test (f),
 * which needs `--expose-gc` (e.g. `NODE_OPTIONS=--expose-gc`) and is skipped
 * otherwise.
 */
import { act, cleanup, render } from "@testing-library/react";
import type * as Motion from "framer-motion";
import { createElement, type HTMLAttributes } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  EngineAdapter,
  EngineSnapshot,
  GameAction,
  GameEvent,
  GameLogEntry,
  SubmitResult,
} from "../../adapter/types";
import { nextSnapshotSeq } from "../../adapter/types";
import { COMBAT_STRIKE_BANDS } from "../../animation/combatStrike";
import { normalizeEvents } from "../../animation/eventNormalizer";
import { trackFlight } from "../../animation/presentationTail";
import { audioManager } from "../../audio/AudioManager";
import { useAnimationStore } from "../../stores/animationStore";
import { useGameStore } from "../../stores/gameStore";
import { useUiStore } from "../../stores/uiStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { getPlayerId } from "../../hooks/usePlayerId";
import { usePreferencesStore } from "../../stores/preferencesStore";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPlayers,
  buildPriorityWaitingFor,
} from "../../test/factories/gameStateFactory";
import { buildObjectMap, gameObjectFactory } from "../../test/factories/gameObjectFactory";
import { PermanentCard } from "../../components/board/PermanentCard";
import { dispatchAction, isDispatchIdle, processRemoteUpdate, turnBannerText } from "../dispatch";

vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof Motion>();
  // The hoisted mock runs before static React bindings initialize.
  const React = await import("react");
  const Div = React.forwardRef<HTMLDivElement, Record<string, unknown>>((props, ref) => {
    const rest = { ...props };
    for (const key of ["animate", "transition", "initial", "exit", "layoutId", "whileHover", "whileTap"]) delete rest[key];
    return React.createElement("div", {
      ...rest as HTMLAttributes<HTMLDivElement>, ref,
      "data-test-rotate": props["data-permanent-card"] === undefined
        ? undefined : JSON.stringify((props.animate as { rotate?: unknown } | undefined)?.rotate),
    });
  });
  return {
    ...actual,
    animate: (element: Element, keyframes: { rotate?: unknown }) => {
      element.setAttribute("data-test-rotate", JSON.stringify(keyframes.rotate));
      return { stop() {} };
    },
    motion: new Proxy(actual.motion, {
      get: (target, property, receiver) => property === "div" ? Div : Reflect.get(target, property, receiver),
    }),
    useReducedMotion: () => false,
  };
});
vi.mock("../../components/card/CardImage.tsx", () => ({ CardImage: () => null }));

const PASS = { type: "PassPriority" } as unknown as GameAction;

/** A priority snapshot tagged by `turn`, stamped with the next global seq. */
function snapshot(turn: number): EngineSnapshot {
  return {
    state: buildGameState({
      waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }),
      turn_number: turn,
    }),
    legalResult: buildLegalActionsResult({ actions: [PASS] }),
    seq: nextSnapshotSeq(),
  };
}

function mountainSnapshot(turn: number, tapped = false): EngineSnapshot {
  const next = snapshot(turn);
  const mountain = gameObjectFactory.land().onBattlefield().withId(7).named("Mountain")
    .params({ tapped, incarnation: 1 }).build();
  return {
    ...next,
    state: { ...next.state, objects: buildObjectMap(mountain), battlefield: [7] },
  };
}

function renderMountain() {
  usePreferencesStore.setState({
    battlefieldCardDisplay: "full_card", tapRotation: "classic",
    pacingMultipliers: { effects: 1, combat: 1, banners: 1 },
  });
  useGameStore.getState().commitEngineSnapshot(mountainSnapshot(0), { events: [] });
  return render(createElement(PermanentCard, { objectId: 7 }));
}

/** An event that normalizes to a real (timed) animation step; `amount` tags it. */
function lifeEvent(amount = -1): GameEvent[] {
  return [{ type: "LifeChanged", data: { player_id: 1, amount } }];
}

/** An event that always starts its own animation step (and flashes the turn banner). */
function turnStarted(playerId: number, turnNumber = 2): GameEvent {
  return { type: "TurnStarted", data: { player_id: playerId, turn_number: turnNumber } };
}

/** The `amount` tag of every committed `LifeChanged`, in history order. */
function lifeAmounts(): number[] {
  return useGameStore
    .getState()
    .eventHistory.flatMap((event) => (event.type === "LifeChanged" ? [event.data.amount] : []));
}

function logEntry(label: string): GameLogEntry {
  return {
    seq: 0,
    turn: 1,
    phase: "PreCombatMain",
    category: "Debug",
    segments: [{ type: "Text", value: label }],
  };
}

/** The test-authored log labels; `debugLog` also writes "[WARN] ..." lines into the log. */
function logLabels(): string[] {
  return useGameStore
    .getState()
    .logHistory.map((entry) => (entry.segments[0].type === "Text" ? entry.segments[0].value : "?"))
    .filter((label) => !label.startsWith("[WARN]"));
}

function setDocumentHidden(hidden: boolean): void {
  Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
}

/** Wrap `commitEngineSnapshot` and record the turn of every snapshot it receives. */
function recordCommits(): number[] {
  const turns: number[] = [];
  const original = useGameStore.getState().commitEngineSnapshot;
  useGameStore.setState({
    commitEngineSnapshot: (snap, opts) => {
      turns.push(snap.state.turn_number);
      return original(snap, opts);
    },
  });
  return turns;
}

// `vi.spyOn` on a zustand store method only patches the current state object;
// every later `set` copies the spy into the next one, out of reach of
// `vi.restoreAllMocks`. The originals are reinstalled after each test instead.
const originalEnqueueSteps = useAnimationStore.getState().enqueueSteps;
const originalFlashTurnBanner = useUiStore.getState().flashTurnBanner;
const originalFlashDiceRoll = useUiStore.getState().flashDiceRoll;

// A queued click is bound to the prompt it was made against, so a remote update that
// replaces the prompt drops a queued PassPriority. A standing preference carries no such binding.
const LOCAL_PREFERENCE: GameAction = { type: "SetPhaseStops", data: { stops: [] } };

describe("processRemoteUpdate queue coalescing", () => {
  let originalCommit: ReturnType<typeof useGameStore.getState>["commitEngineSnapshot"];
  let restorePreferences = () => {};

  beforeEach(() => {
    useGameStore.getState().reset();
    originalCommit = useGameStore.getState().commitEngineSnapshot;
    const preferences = usePreferencesStore.getState();
    restorePreferences = () => { usePreferencesStore.setState(preferences); };
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    setDocumentHidden(false);
    vi.useFakeTimers();
  });

  afterEach(async () => {
    cleanup();
    await vi.runAllTimersAsync();
    useGameStore.setState({ commitEngineSnapshot: originalCommit });
    useAnimationStore.setState({ enqueueSteps: originalEnqueueSteps });
    useUiStore.setState({
      flashTurnBanner: originalFlashTurnBanner,
      flashDiceRoll: originalFlashDiceRoll,
    });
    setDocumentHidden(false);
    restorePreferences();
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it("drops a hidden spectator's deferred banner after an eventless takeback snapshot", async () => {
    const multiplayer = useMultiplayerStore.getState();
    const preferences = usePreferencesStore.getState();
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    try {
      useGameStore.setState({ gameMode: "spectate" });
      useMultiplayerStore.setState({ isSpectator: true });
      usePreferencesStore.setState({
        pacingMultipliers: { ...preferences.pacingMultipliers, banners: 1 },
      });
      setDocumentHidden(true);
      const nextTurn = snapshot(2);
      nextTurn.state.active_player = 1;
      await processRemoteUpdate(nextTurn, [turnStarted(1)], []);
      expect(useGameStore.getState().gameState?.turn_number).toBe(2);
      expect(useUiStore.getState().showTurnBanner).toBe(false);

      const takeback = snapshot(1);
      takeback.state.active_player = 0;
      await processRemoteUpdate(takeback, [], []);
      expect(useGameStore.getState().gameState).toBe(takeback.state);
      setDocumentHidden(false);
      visibility.mockReturnValue("visible");
      document.dispatchEvent(new Event("visibilitychange"));
      expect(useUiStore.getState().showTurnBanner).toBe(false);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      useUiStore.getState().resetTurnBanner();
      useMultiplayerStore.setState({ isSpectator: multiplayer.isSpectator });
      usePreferencesStore.setState({ pacingMultipliers: preferences.pacingMultipliers });
    }
  });

  function ownDrawSnapshots() {
    const before = snapshot(2);
    const after = snapshot(2);
    const players = buildPlayers([0, 1]);
    players[0].library = [21, 22, 23];
    players[0].hand = [24];
    before.state.players = players;
    after.state.players = [{ ...players[0], hand: [24, 21, 22], library: [23] }, players[1]];
    return { before, after };
  }

  it("commits a queued update while the hand holds the drawn card's veil (art no longer holds anything)", async () => {
    useGameStore.setState({ gameMode: "online" });
    usePreferencesStore.setState({ pacingMultipliers: { effects: 1, combat: 1, banners: 1 } });
    const { before, after } = ownDrawSnapshots();
    await processRemoteUpdate(before, []);
    const cancel = vi.fn();
    const releaseVeil = useAnimationStore.getState().holdDrawVeil(21);
    const finishTail = trackFlight(after.seq, cancel);
    const draws: GameEvent[] = [21, 22].flatMap((object_id, index) => [
      { type: "ZoneChanged", data: { object_id, from: "Library", to: "Hand" } },
      { type: "CardDrawn", data: { object_id, player_id: 0, nth_in_turn: index + 1, nth_in_step: index + 1 } },
    ]);
    const draw = processRemoteUpdate(after, draws);
    const following = snapshot(3);
    const next = processRemoteUpdate(following, []);
    try {
      await vi.advanceTimersByTimeAsync(1_000);
      expect(useGameStore.getState().gameState).toBe(following.state);
      expect(isDispatchIdle()).toBe(true);
      expect(cancel).not.toHaveBeenCalled();
      expect(useAnimationStore.getState().drawVeils.has(21)).toBe(true);
    } finally {
      releaseVeil();
      finishTail();
      await Promise.all([draw, next]);
    }
  });

  it("(a) coalesces 50 background updates behind an in-flight animation", async () => {
    const commits = recordCommits();

    // Update 1 starts animating immediately and holds the mutex on a timer.
    const settled: number[] = [];
    const calls: Promise<void>[] = [];
    for (let i = 1; i <= 50; i++) {
      if (i === 2) setDocumentHidden(true);
      calls.push(
        processRemoteUpdate(snapshot(i), lifeEvent(-i), [logEntry(`log-${i}`)]).then(() => {
          settled.push(i);
        }),
      );
    }
    await vi.advanceTimersByTimeAsync(0);
    expect(commits).toEqual([]); // still animating: nothing committed yet

    await vi.runAllTimersAsync();
    await Promise.all(calls);

    // In-flight update + ONE merged entry for the other 49 — not 50 entries.
    expect(commits).toEqual([1, 50]);
    expect(useGameStore.getState().gameState?.turn_number).toBe(50);
    expect(logLabels()).toEqual(Array.from({ length: 50 }, (_, i) => `log-${i + 1}`));
    // No event lost or duplicated by the merge, and history keeps arrival order.
    expect(lifeAmounts()).toEqual(Array.from({ length: 50 }, (_, i) => -(i + 1)));
    // Every caller's promise resolved, in arrival order.
    expect(settled).toEqual(Array.from({ length: 50 }, (_, i) => i + 1));
    expect(isDispatchIdle()).toBe(true);
  });

  it("(e) settles 20,000 merged callers without unbounded recursion", async () => {
    setDocumentHidden(true);
    let resolved = 0;
    const calls = Array.from({ length: 20_000 }, (_, i) =>
      processRemoteUpdate(snapshot(i + 1), [], []).then(() => {
        resolved += 1;
      }),
    );
    await vi.runAllTimersAsync();
    await Promise.all(calls);
    expect(resolved).toBe(20_000);
    expect(useGameStore.getState().gameState?.turn_number).toBe(20_000);
  });

  it("(j) merges large non-empty sidecar batches in order without mutating callers' arrays", async () => {
    const first = lifeEvent();
    const firstLog = [logEntry("log-1")];
    const calls: Promise<void>[] = [processRemoteUpdate(snapshot(1), lifeEvent(), [logEntry("log-0")])];
    setDocumentHidden(true);
    calls.push(processRemoteUpdate(snapshot(2), first, firstLog));
    for (let i = 3; i <= 2_000; i++) {
      calls.push(processRemoteUpdate(snapshot(i), lifeEvent(), [logEntry(`log-${i - 1}`)]));
    }
    await vi.runAllTimersAsync();
    await Promise.all(calls);
    expect(first).toHaveLength(1);
    expect(firstLog).toHaveLength(1);
    expect(logLabels()).toEqual(Array.from({ length: 2_000 }, (_, i) => `log-${i}`));
  });

  // Needs `--expose-gc` (e.g. NODE_OPTIONS=--expose-gc); a plain run skips it.
  // WeakRef is outside this project's TS lib, so it is reached through a narrow local type.
  const gc = (globalThis as { gc?: () => void }).gc;
  const WeakRefCtor = (globalThis as {
    WeakRef?: new (target: object) => { deref(): object | undefined };
  }).WeakRef;
  it.runIf(typeof gc === "function" && WeakRefCtor !== undefined)(
    "(f) does not retain superseded snapshots while their merged entry waits",
    async () => {
      // Update 1 holds the mutex on its animation timer; 2..101 merge into one entry.
      const calls: Promise<void>[] = [processRemoteUpdate(snapshot(1), lifeEvent(), [])];
      setDocumentHidden(true);
      const refs: { deref(): object | undefined }[] = [];
      for (let i = 2; i <= 101; i++) {
        const snap = snapshot(i);
        refs.push(new WeakRefCtor!(snap));
        calls.push(processRemoteUpdate(snap, lifeEvent(), []));
      }
      await vi.advanceTimersByTimeAsync(0);
      for (let i = 0; i < 5; i++) {
        gc!();
        await Promise.resolve();
      }
      // Only the newest (winning) snapshot may still be alive while queued.
      const alive = refs.filter((ref) => ref.deref() !== undefined).length;
      expect(alive).toBeLessThanOrEqual(1);
      await vi.runAllTimersAsync();
      await Promise.all(calls);
    },
  );

  it("(g) releases an animation wait already in progress when the tab becomes hidden", async () => {
    const running = processRemoteUpdate(snapshot(1), lifeEvent(), []);
    await vi.advanceTimersByTimeAsync(0);
    expect(vi.getTimerCount()).toBeGreaterThan(0); // animating, not committed yet
    expect(useGameStore.getState().gameState?.turn_number).not.toBe(1);

    setDocumentHidden(true);
    document.dispatchEvent(new Event("visibilitychange"));
    await vi.advanceTimersByTimeAsync(0); // no animation time elapses
    await running;
    expect(useGameStore.getState().gameState?.turn_number).toBe(1);
  });

  it("(g2) hiding mid-animation clears the queued animation steps and pending step SFX", async () => {
    useAnimationStore.getState().clearQueue();
    const sfx = vi.spyOn(audioManager, "playSfxForStep");
    // Several steps, so later steps' SFX are scheduled on timers (the first plays at once).
    const steps: GameEvent[] = [...lifeEvent(), turnStarted(1), ...lifeEvent(), turnStarted(0)];
    expect(normalizeEvents(steps).length).toBeGreaterThanOrEqual(2);
    const running = processRemoteUpdate(snapshot(1), steps, []);
    await vi.advanceTimersByTimeAsync(0);
    expect(useAnimationStore.getState().activeStep).not.toBeNull();
    const playedBeforeHide = sfx.mock.calls.length;
    expect(playedBeforeHide).toBe(1); // only the first step's SFX so far; the rest wait on timers

    setDocumentHidden(true);
    document.dispatchEvent(new Event("visibilitychange"));
    await running;
    expect(useAnimationStore.getState().queue).toEqual([]);
    expect(useAnimationStore.getState().activeStep).toBeNull();
    await vi.runAllTimersAsync(); // no stale step SFX fires later
    expect(sfx.mock.calls.length).toBe(playedBeforeHide);
  });

  it("(h) a skipped catch-up batch queues no per-event dice notices", async () => {
    setDocumentHidden(true);
    const flash = vi.spyOn(useUiStore.getState(), "flashDiceRoll");
    const coin: GameEvent[] = [{ type: "CoinFlipped", data: { player_id: 1, won: true } }];
    const calls = Array.from({ length: 20 }, (_, i) => processRemoteUpdate(snapshot(i + 1), coin, []));
    await vi.advanceTimersByTimeAsync(0);
    await Promise.all(calls);
    expect(flash).not.toHaveBeenCalled();
    expect(useGameStore.getState().gameState?.turn_number).toBe(20);
  });

  it("(b) does not wait on animation timers while the document is hidden", async () => {
    setDocumentHidden(true);
    const sfx = vi.spyOn(audioManager, "playSfxForStep");
    const commits = recordCommits();

    const calls = Array.from({ length: 20 }, (_, i) =>
      processRemoteUpdate(snapshot(i + 1), lifeEvent(), [logEntry(`log-${i + 1}`)]),
    );
    // Flush microtasks only — fake timers are NOT advanced by any animation duration.
    await vi.advanceTimersByTimeAsync(0);
    await Promise.all(calls);

    expect(vi.getTimerCount()).toBe(0);
    expect(useGameStore.getState().gameState?.turn_number).toBe(20);
    expect(logLabels()).toEqual(Array.from({ length: 20 }, (_, i) => `log-${i + 1}`));
    expect(commits).toEqual([1, 20]);
    expect(sfx).not.toHaveBeenCalled();
    expect(isDispatchIdle()).toBe(true);
  });

  it("(b2) resumes normal animations for new updates once the document is visible again", async () => {
    setDocumentHidden(true);
    await processRemoteUpdate(snapshot(1), lifeEvent(), []);
    expect(vi.getTimerCount()).toBe(0);

    setDocumentHidden(false);
    const visible = processRemoteUpdate(snapshot(2), lifeEvent(), []);
    await vi.advanceTimersByTimeAsync(0);
    expect(vi.getTimerCount()).toBeGreaterThan(0); // animating again
    expect(useGameStore.getState().gameState?.turn_number).toBe(1);

    await vi.runAllTimersAsync();
    await visible;
    expect(useGameStore.getState().gameState?.turn_number).toBe(2);
  });

  it("plays every visible update for its full beat before committing its own snapshot", async () => {
    const commits = recordCommits();
    const [beat] = normalizeEvents(lifeEvent());
    const updates = [1, 2, 3, 4, 5];
    const settled: number[] = [];
    const pending = updates.map((i) =>
      processRemoteUpdate(snapshot(i), lifeEvent(-i)).then(() => { settled.push(i); }),
    );
    for (const i of updates) {
      await vi.advanceTimersByTimeAsync(beat.duration - 1);
      expect(commits).toEqual(updates.slice(0, i - 1));
      expect(settled).toEqual(updates.slice(0, i - 1));
      expect(useAnimationStore.getState().animationNewState?.turn_number).toBe(i);
      await vi.advanceTimersByTimeAsync(1);
      expect(commits).toEqual(updates.slice(0, i));
    }
    await Promise.all(pending);
    expect(settled).toEqual(updates);
    expect(lifeAmounts()).toEqual([-1, -2, -3, -4, -5]);
    expect(isDispatchIdle()).toBe(true);
  });

  it("bounds a visible burst while retaining ordered history and settling every caller", async () => {
    const commits = recordCommits();
    const enqueue = vi.spyOn(useAnimationStore.getState(), "enqueueSteps");
    const updates = Array.from({ length: 50 }, (_, i) => i + 1);
    const settled: number[] = [];
    const calls = updates.map((i) =>
      processRemoteUpdate(snapshot(i), lifeEvent(-i), [logEntry(`log-${i}`)])
        .then(() => { settled.push(i); }),
    );
    await vi.advanceTimersByTimeAsync(0);
    expect(commits).toEqual([]);
    expect(settled).toEqual([]);

    await vi.runAllTimersAsync();
    await Promise.all(calls);

    // One in flight plus four queued snapshots; overflow shares the last pair.
    expect(commits).toEqual([1, 2, 3, 4, 50]);
    expect(enqueue).toHaveBeenCalledTimes(4);
    expect(useGameStore.getState().gameState?.turn_number).toBe(50);
    expect(logLabels()).toEqual(updates.map((i) => `log-${i}`));
    expect(lifeAmounts()).toEqual(updates.map((i) => -i));
    expect(settled).toEqual(updates);
    expect(isDispatchIdle()).toBe(true);
  });

  it.each([
    { type: "SpellCast", position: "the original tail", turns: [6] },
    { type: "SpellCast", position: "an overflow update", turns: [7] },
    { type: "TokenCreated", position: "both tail and overflow", turns: [6, 7] },
  ] as const)("plays $type from $position once through visible catch-up", async ({ type, turns }) => {
    const summon = (id: number): GameEvent => type === "SpellCast"
      ? { type, data: { card_id: id, controller: 1, object_id: id } }
      : { type, data: { object_id: id, name: "Bear", source_id: 9 } };
    const playSfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
    const playbackCount = () => playSfx.mock.calls.filter(([key]) => key === type).length;

    const ordinary = processRemoteUpdate(snapshot(1), [summon(7)]);
    await vi.runAllTimersAsync();
    await ordinary;
    expect(playbackCount()).toBe(1);
    playSfx.mockClear();

    const burstSummons = new Map<number, GameEvent>(turns.map((turn) => [turn, summon(turn + 2)]));
    const calls = [2, 3, 4, 5, 6, 7, 8].map((turn) => {
      const event = burstSummons.get(turn);
      return processRemoteUpdate(snapshot(turn), event ? [event] : lifeEvent());
    });
    await vi.runAllTimersAsync();
    await Promise.all(calls);

    expect(useGameStore.getState().gameState?.turn_number).toBe(8);
    for (const summon of burstSummons.values()) {
      expect(useGameStore.getState().eventHistory).toContainEqual(summon);
    }
    expect(playbackCount()).toBe(1);
  });

  it.each([
    { description: "drops a stale tail's cue", order: [1, 2, 3, 5, 4, 6], castTurn: 4, sounds: 0 },
    { description: "keeps the winning tail's cue", order: [1, 2, 3, 4, 6, 5], castTurn: 6, sounds: 1 },
    { description: "drops an older arrival's cue", order: [1, 2, 3, 4, 6, 5], castTurn: 5, sounds: 0 },
  ])("$description when the burst arrives out of order", async ({ order, castTurn, sounds }) => {
    const playSfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
    const revisions = [1, 2, 3, 4, 5, 6].map(snapshot);
    const cast: GameEvent = { type: "SpellCast", data: { card_id: 7, controller: 1, object_id: 7 } };
    const calls = order.map((turn) => processRemoteUpdate(revisions[turn - 1], turn === castTurn ? [cast] : lifeEvent()));

    await vi.runAllTimersAsync();
    await Promise.all(calls);
    expect(useGameStore.getState().gameState?.turn_number).toBe(6);
    expect(useGameStore.getState().eventHistory).toContainEqual(cast);
    expect(playSfx.mock.calls.filter(([type]) => type === "SpellCast")).toHaveLength(sounds);
  });

  it("retires a merged cast's cue when a newer update arrives in a hidden tab", async () => {
    const playSfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
    const calls = [1, 2, 3, 4, 5].map((turn) => processRemoteUpdate(snapshot(turn), lifeEvent()));
    const cast: GameEvent = { type: "SpellCast", data: { card_id: 7, controller: 1, object_id: 7 } };
    calls.push(processRemoteUpdate(snapshot(6), [cast]));
    setDocumentHidden(true);
    calls.push(processRemoteUpdate(snapshot(7), lifeEvent()));
    setDocumentHidden(false);

    await vi.runAllTimersAsync();
    await Promise.all(calls);
    expect(useGameStore.getState().eventHistory).toContainEqual(cast);
    expect(playSfx.mock.calls.map(([type]) => type)).not.toContain("SpellCast");
  });

  it("does not replay a hidden arrival when the remote burst drains in the foreground", async () => {
    const playSfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
    const calls = [1, 2, 3, 4, 5].map((turn) => processRemoteUpdate(snapshot(turn), lifeEvent()));
    const cast: GameEvent = { type: "SpellCast", data: { card_id: 7, controller: 1, object_id: 7 } };
    setDocumentHidden(true);
    calls.push(processRemoteUpdate(snapshot(6), [cast]));
    setDocumentHidden(false);
    calls.push(processRemoteUpdate(snapshot(7), lifeEvent()));

    await vi.runAllTimersAsync();
    await Promise.all(calls);
    expect(useGameStore.getState().eventHistory).toContainEqual(cast);
    expect(playSfx.mock.calls.map(([type]) => type)).not.toContain("SpellCast");
  });

  it.each([
    { position: "before", echoFirst: false },
    { position: "after", echoFirst: true },
  ])("sounds an opponent's cast merged $position this seat's own echoed cast", async ({ echoFirst }) => {
    const playSfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
    const castSounds = () => playSfx.mock.calls.filter(([key]) => key === "SpellCast").length;
    const castBy = (controller: number): GameEvent[] =>
      [{ type: "SpellCast", data: { card_id: controller, controller, object_id: controller } }];
    const own = castBy(0);
    const revisions = [1, 2, 3, 4, 5, 6].map(snapshot);
    let reply!: (result: SubmitResult) => void;
    const adapter = {
      dispose: vi.fn(),
      submitAction: vi.fn(() => new Promise<SubmitResult>((resolve) => { reply = resolve; })),
      getSnapshot: vi.fn(async () => revisions[4]),
    } as unknown as EngineAdapter;
    useGameStore.setState({ gameId: null, gameMode: "online", adapter, gameState: buildGameState() });

    const local = dispatchAction(LOCAL_PREFERENCE, 0);
    await vi.advanceTimersByTimeAsync(0);
    const calls = [0, 1, 2, 3].map((turn) => processRemoteUpdate(revisions[turn], lifeEvent()));
    const [first, second] = echoFirst ? [own, castBy(1)] : [castBy(1), own];
    calls.push(processRemoteUpdate(revisions[4], first), processRemoteUpdate(revisions[5], second));
    // The reply carries the same event list as its echo.
    reply({ events: own });
    await vi.runAllTimersAsync();
    await Promise.all([local, ...calls]);

    // One for this seat's own animated cast, one for the merged entry.
    expect(castSounds()).toBe(2);
    expect(useGameStore.getState().eventHistory.flatMap((event) =>
      event.type === "SpellCast" ? [event.data.controller] : []).toSorted()).toEqual([0, 1]);
  });

  it("keeps combat and death visible behind a burst of remote priority passes", async () => {
    const commits = recordCommits();
    const originalEnqueue = useAnimationStore.getState().enqueueSteps;
    const enqueue = vi.spyOn(useAnimationStore.getState(), "enqueueSteps");
    const attacker = gameObjectFactory.withId(1).creature(5, 5).onBattlefield().build();
    const blocker = gameObjectFactory.withId(2).creature(1, 1).onBattlefield().build();
    const waiting = processRemoteUpdate(snapshot(1), lifeEvent());
    const passes: GameEvent[] = Array.from({ length: 8 }, (_, index) =>
      ({ type: "PriorityPassed", data: { player_id: index % 2 } }));
    const pendingPasses = passes.map((event, index) => {
      const pass = snapshot(index + 2);
      if (index === passes.length - 1) {
        pass.state.objects = buildObjectMap(attacker, blocker);
        pass.state.battlefield = [1, 2];
        pass.state.combat = {
          attackers: [{ object_id: 1, defending_player: 1, attack_target: { type: "Player", data: 1 } }],
          blocker_assignments: { 1: [2] }, blocker_to_attacker: { 2: [1] }, blockers_declared_by: [1],
          pending_blocker_declaration_events: [], damage_assignments: {}, pending_damage: [],
          first_strike_done: false, damage_step_index: null, regular_damage_done: false,
        };
      }
      return processRemoteUpdate(pass, [event], [logEntry(`pass-${index}`)]);
    });
    const afterCombat = snapshot(10);
    afterCombat.state.objects = buildObjectMap(attacker);
    afterCombat.state.battlefield = [1];
    let blockerAtPresentation: unknown;
    enqueue.mockImplementation((steps, seq, runId) => {
      if (seq === afterCombat.seq) blockerAtPresentation = useGameStore.getState().gameState?.objects[2];
      originalEnqueue(steps, seq, runId);
    });
    const attackerHit: GameEvent = {
      type: "DamageDealt", data: { source_id: 1, target: { Object: 2 }, amount: 5, is_combat: true },
    };
    const blockerHit: GameEvent = {
      type: "DamageDealt", data: { source_id: 2, target: { Object: 1 }, amount: 1, is_combat: true },
    };
    const death: GameEvent = { type: "CreatureDestroyed", data: { object_id: 2, source_id: 1 } };
    const combat = processRemoteUpdate(afterCombat, [blockerHit, attackerHit, death]);

    await vi.runAllTimersAsync();
    await Promise.all([waiting, ...pendingPasses, combat]);

    const effects = enqueue.mock.calls.find(([, seq]) => seq === afterCombat.seq)?.[0]
      .flatMap((step) => step.effects) ?? [];
    const hits = effects.filter(({ event }) => event.type === "DamageDealt");
    expect(hits.map(({ event }) => event)).toEqual([attackerHit, blockerHit]);
    expect(hits.map(({ strikeBand }) => strikeBand)).toEqual([COMBAT_STRIKE_BANDS.heavy, COMBAT_STRIKE_BANDS.heavy]);
    expect(effects.map(({ event }) => event)).toContainEqual(death);
    expect(blockerAtPresentation).toEqual(blocker);
    expect(useGameStore.getState().gameState?.objects[2]).toBeUndefined();
    expect(commits).toEqual([1, 9, 10]);
    expect(useGameStore.getState().eventHistory.filter((event) => event.type === "PriorityPassed")).toEqual(passes);
    expect(logLabels()).toEqual(passes.map((_, index) => `pass-${index}`));
    expect(isDispatchIdle()).toBe(true);
  });

  it("animates every update when passes alternate with them", async () => {
    const enqueue = vi.spyOn(useAnimationStore.getState(), "enqueueSteps");
    const pass = (): GameEvent[] => [{ type: "PriorityPassed", data: { player_id: 1 } }];
    const updates = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map(snapshot);
    // One in flight, then pass and change in turn: four animated updates and five passes wait.
    const calls = updates.map((update, index) =>
      processRemoteUpdate(update, index % 2 === 0 ? lifeEvent(-index - 1) : pass()));

    await vi.runAllTimersAsync();
    await Promise.all(calls);
    expect(enqueue.mock.calls.filter(([steps]) => steps.length > 0).map(([, seq]) => seq))
      .toEqual(updates.filter((_, index) => index % 2 === 0).map(({ seq }) => seq));
    expect(lifeAmounts()).toEqual([-1, -3, -5, -7, -9]);
    expect(useGameStore.getState().gameState?.turn_number).toBe(10);
  });

  it("stays bounded when passes alternate with a backlog that is already full", async () => {
    const commits = recordCommits();
    const calls = Array.from({ length: 40 }, (_, index) => processRemoteUpdate(
      snapshot(index + 1),
      index < 5 || index % 2 === 0 ? lifeEvent() : [{ type: "PriorityPassed", data: { player_id: 1 } }],
    ));

    await vi.runAllTimersAsync();
    await Promise.all(calls);
    // The first in flight, the full backlog, and one catch-up entry for all the rest.
    expect(commits).toEqual([1, 2, 3, 4, 5, 40]);
    expect(lifeAmounts()).toHaveLength(22);
  });

  it("coalesces eventless and priority updates without swallowing the adjacent coin flip", async () => {
    const flash = vi.spyOn(useUiStore.getState(), "flashDiceRoll");
    const commit = vi.spyOn(useGameStore.getState(), "commitEngineSnapshot");
    const first = snapshot(1);
    const eventless = snapshot(2);
    const next = snapshot(3);
    next.legalResult = buildLegalActionsResult({ actions: [{ type: "Concede", data: { player_id: 0 } }] });
    const coinSnapshot = snapshot(4);
    const calls = [
      processRemoteUpdate(first, lifeEvent()),
      processRemoteUpdate(eventless, []),
      processRemoteUpdate(next, [{ type: "PriorityPassed", data: { player_id: 1 } }]),
      processRemoteUpdate(coinSnapshot, [{ type: "CoinFlipped", data: { player_id: 1, won: true } }]),
    ];

    await vi.runAllTimersAsync();
    await Promise.all(calls);
    expect(commit.mock.calls.map(([committed]) => committed)).toEqual([first, next, coinSnapshot]);
    expect(flash).toHaveBeenCalledTimes(1);
  });

  it("settles a visible merge tap without a flash and presents the next ordinary tap", async () => {
    const { container } = renderMountain();
    const card = () => container.querySelector('[data-permanent-card="7"]');
    const tap: GameEvent = { type: "PermanentTapped", data: { object_id: 7 } };
    const commits = recordCommits();
    const [beat] = normalizeEvents(lifeEvent());
    const calls: Promise<void>[] = [];
    await act(async () => {
      for (let turn = 1; turn <= 6; turn++) {
        calls.push(processRemoteUpdate(mountainSnapshot(turn, turn === 6),
          turn === 6 ? [...lifeEvent(), tap] : lifeEvent()));
      }
      await vi.advanceTimersByTimeAsync(beat.duration * 4);
      await Promise.all(calls);
    });
    expect(commits).to.deep.equal([1, 2, 3, 4, 6]);
    expect(card()?.getAttribute("data-test-rotate")).to.equal("90");
    expect(container.querySelector("[data-tap-flash]")).to.equal(null);
    expect(useGameStore.getState().events).to.deep.include(tap);
    expect(useGameStore.getState().eventHistory).to.deep.include(tap);

    await act(async () => {
      await processRemoteUpdate(mountainSnapshot(7), []);
    });
    expect(card()?.getAttribute("data-test-rotate")).to.equal("0");
    expect(container.querySelector("[data-tap-flash]")).to.equal(null);
    await act(async () => {
      await processRemoteUpdate(mountainSnapshot(8, true), [tap]);
    });
    expect(card()?.getAttribute("data-test-rotate")).to.equal(JSON.stringify([null, 95, 90]));
    expect(container.querySelectorAll("[data-tap-flash]").length).to.equal(1);
  });

  it("settles a single unmerged hidden-arrival tap after becoming visible without a flash", async () => {
    const { container } = renderMountain();
    const card = container.querySelector('[data-permanent-card="7"]');
    const tap: GameEvent = { type: "PermanentTapped", data: { object_id: 7 } };
    const commits = recordCommits();
    const [beat] = normalizeEvents(lifeEvent());
    await act(async () => {
      const running = processRemoteUpdate(mountainSnapshot(1), lifeEvent());
      setDocumentHidden(true);
      const queued = processRemoteUpdate(mountainSnapshot(2, true), [tap]);
      setDocumentHidden(false);
      await vi.advanceTimersByTimeAsync(beat.duration);
      await Promise.all([running, queued]);
    });
    expect(commits).to.deep.equal([1, 2]);
    expect(card?.getAttribute("data-test-rotate")).to.equal("90");
    expect(container.querySelector("[data-tap-flash]")).to.equal(null);
    expect(useGameStore.getState().events).to.deep.include(tap);
    expect(useGameStore.getState().eventHistory).to.deep.include(tap);

    await act(async () => {
      await processRemoteUpdate(mountainSnapshot(3), []);
    });
    expect(card?.getAttribute("data-test-rotate")).to.equal("0");
    await act(async () => {
      await processRemoteUpdate(mountainSnapshot(4, true), [tap]);
    });
    expect(card?.getAttribute("data-test-rotate")).to.equal(JSON.stringify([null, 95, 90]));
    expect(container.querySelectorAll("[data-tap-flash]").length).to.equal(1);
  });

  it("does not replay a tap that finishes hidden when its card remounts, then presents the next ordinary tap", async () => {
    const first = renderMountain();
    first.unmount();
    const tap: GameEvent = { type: "PermanentTapped", data: { object_id: 7 } };
    const running = processRemoteUpdate(mountainSnapshot(1, true), [...lifeEvent(), tap]);
    await vi.advanceTimersByTimeAsync(0);
    expect(useGameStore.getState().gameState?.objects[7].tapped).to.equal(false);
    expect(useAnimationStore.getState().activeStep).not.to.equal(null);

    setDocumentHidden(true);
    document.dispatchEvent(new Event("visibilitychange"));
    await running;
    expect(useGameStore.getState().gameState?.objects[7].tapped).to.equal(true);
    expect(useGameStore.getState().events).to.deep.include(tap);
    expect(useGameStore.getState().eventHistory).to.deep.include(tap);

    // No time advances: remount within the pending edge's 100 ms mount window.
    setDocumentHidden(false);
    const { container } = render(createElement(PermanentCard, { objectId: 7 }));
    const card = container.querySelector('[data-permanent-card="7"]');
    expect(container.querySelector("[data-tap-flash]")).to.equal(null);
    expect(card?.getAttribute("data-test-rotate")).to.equal("90");
    await act(async () => {
      await processRemoteUpdate(mountainSnapshot(2), []);
    });
    expect(container.querySelector("[data-tap-flash]")).to.equal(null);
    await act(async () => {
      await processRemoteUpdate(mountainSnapshot(3, true), [tap]);
    });
    expect(card?.getAttribute("data-test-rotate")).to.equal(JSON.stringify([null, 95, 90]));
    expect(container.querySelectorAll("[data-tap-flash]").length).to.equal(1);
  });

  it("(l) a merged batch spanning several turn starts flashes only the latest turn's banner", async () => {
    const me = getPlayerId();
    const opponent = me === 0 ? 1 : 0;
    const banner = vi.spyOn(useUiStore.getState(), "flashTurnBanner");
    const first = processRemoteUpdate(snapshot(1), lifeEvent(), []); // in flight
    const otherTurn = snapshot(2);
    otherTurn.state.active_player = opponent;
    const myTurn = snapshot(3);
    myTurn.state.active_player = me;
    setDocumentHidden(true);
    const calls = [
      first,
      processRemoteUpdate(otherTurn, [turnStarted(opponent)], []),
      processRemoteUpdate(myTurn, [turnStarted(me, 3)], []),
    ];
    await vi.runAllTimersAsync();
    await Promise.all(calls);

    expect(banner).toHaveBeenCalledTimes(1);
    expect(banner.mock.calls[0][0]).toBe("YOUR TURN");
  });

  it("shows the committed turn on return when a late older turn joined the hidden batch", async () => {
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    const me = getPlayerId();
    const opponent = me === 0 ? 1 : 0;
    const first = processRemoteUpdate(snapshot(1), lifeEvent());
    const older = snapshot(2);
    const newer = snapshot(3);
    older.state.active_player = opponent;
    newer.state.active_player = me;
    setDocumentHidden(true);
    try {
      const current = processRemoteUpdate(newer, [turnStarted(me, 3)]);
      const delayed = processRemoteUpdate(older, [turnStarted(opponent)]);
      await vi.runAllTimersAsync();
      await Promise.all([first, current, delayed]);

      expect(useGameStore.getState().gameState).toBe(newer.state);
      expect(useUiStore.getState().showTurnBanner).toBe(false);
      visibility.mockReturnValue("visible");
      setDocumentHidden(false);
      document.dispatchEvent(new Event("visibilitychange"));

      expect(useUiStore.getState().showTurnBanner).toBe(true);
      expect(useUiStore.getState().turnBannerIsYours).toBe(true);
    } finally {
      useUiStore.getState().resetTurnBanner();
      visibility.mockRestore();
    }
  });

  it("(c) never reorders a remote update across a queued local action", async () => {
    const r1 = snapshot(1);
    const localSnap = snapshot(2);
    const r2 = snapshot(3);
    const r3 = snapshot(4);
    const commits = recordCommits();

    const adapter = {
      initialize: vi.fn(),
      initializeGame: vi.fn(),
      restoreState: vi.fn(),
      estimateBracket: vi.fn(),
      dispose: vi.fn(),
      submitAction: vi.fn(async (): Promise<SubmitResult> => ({
        events: [],
        log_entries: [logEntry("local")],
      })),
      getSnapshot: vi.fn(async () => localSnap),
    } as unknown as EngineAdapter;
    useGameStore.setState({
      gameId: null,
      gameMode: "ai",
      adapter,
      gameState: buildGameState({ waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }) }),
      waitingFor: buildPriorityWaitingFor({ data: { player: 0 } }),
      legalActions: [PASS],
    });

    const calls = [
      processRemoteUpdate(r1, lifeEvent(), [logEntry("r1")]), // in flight (animating)
      dispatchAction(LOCAL_PREFERENCE, 0), // queued local
      processRemoteUpdate(r2, lifeEvent(), [logEntry("r2")]), // queued after the local
      processRemoteUpdate(r3, lifeEvent(), [logEntry("r3")]),
    ];
    await vi.runAllTimersAsync();
    await Promise.all(calls);

    expect(adapter.submitAction).toHaveBeenCalledTimes(1);
    // Visible remote entries retain their own snapshots, on either side of a local.
    expect(commits).toEqual([1, 2, 3, 4]);
    expect(logLabels()).toEqual(["r1", "local", "r2", "r3"]);
    expect(useGameStore.getState().gameState?.turn_number).toBe(4);
  });

  it("(c2) a full queue ending in a local action: the next remote gets its own entry and the one after merges into it", async () => {
    const [r1, a, b, c, d, localSnap, e, f] = Array.from({ length: 8 }, (_, i) => snapshot(i + 1));
    const commits = recordCommits();
    const adapter = {
      initialize: vi.fn(),
      initializeGame: vi.fn(),
      restoreState: vi.fn(),
      estimateBracket: vi.fn(),
      dispose: vi.fn(),
      submitAction: vi.fn(async (): Promise<SubmitResult> => ({
        events: [],
        log_entries: [logEntry("local")],
      })),
      getSnapshot: vi.fn(async () => localSnap),
    } as unknown as EngineAdapter;
    useGameStore.setState({
      gameId: null,
      gameMode: "ai",
      adapter,
      gameState: buildGameState({ waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }) }),
      waitingFor: buildPriorityWaitingFor({ data: { player: 0 } }),
      legalActions: [PASS],
    });

    const calls = [
      processRemoteUpdate(r1, lifeEvent(), [logEntry("r1")]), // in flight
      // Four visible entries fill the queue to MAX_ANIMATED_BACKLOG...
      processRemoteUpdate(a, lifeEvent(), [logEntry("a")]),
      processRemoteUpdate(b, lifeEvent(), [logEntry("b")]),
      processRemoteUpdate(c, lifeEvent(), [logEntry("c")]),
      processRemoteUpdate(d, lifeEvent(), [logEntry("d")]),
      dispatchAction(LOCAL_PREFERENCE, 0), // ...a local action sits at the tail...
      processRemoteUpdate(e, lifeEvent(), [logEntry("e")]), // ...so e gets its own entry
      processRemoteUpdate(f, lifeEvent(), [logEntry("f")]), // ...and f merges into e
    ];
    await vi.runAllTimersAsync();
    await Promise.all(calls);

    expect(adapter.submitAction).toHaveBeenCalledTimes(1);
    // The local action is a barrier: nothing merged across it, and e+f shared one pair.
    expect(commits).toEqual([1, 2, 3, 4, 5, 6, 8]);
    expect(logLabels()).toEqual(["r1", "a", "b", "c", "d", "local", "e", "f"]);
    expect(useGameStore.getState().gameState?.turn_number).toBe(8);
    expect(isDispatchIdle()).toBe(true);
  });

  it("(i) a hidden local action queues no animation steps and does not wait on timers", async () => {
    setDocumentHidden(true);
    const enqueue = vi.spyOn(useAnimationStore.getState(), "enqueueSteps");
    const flash = vi.spyOn(useUiStore.getState(), "flashDiceRoll");
    const adapter = {
      initialize: vi.fn(),
      initializeGame: vi.fn(),
      restoreState: vi.fn(),
      estimateBracket: vi.fn(),
      dispose: vi.fn(),
      submitAction: vi.fn(async (): Promise<SubmitResult> => ({
        events: [...lifeEvent(), { type: "CoinFlipped", data: { player_id: 0, won: true } }],
        log_entries: [logEntry("local")],
      })),
      getSnapshot: vi.fn(async () => snapshot(2)),
    } as unknown as EngineAdapter;
    useGameStore.setState({
      gameId: null,
      gameMode: "ai",
      adapter,
      gameState: buildGameState({ waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }) }),
      waitingFor: buildPriorityWaitingFor({ data: { player: 0 } }),
      legalActions: [PASS],
    });

    const local = dispatchAction(LOCAL_PREFERENCE, 0);
    await vi.advanceTimersByTimeAsync(0); // no animation time elapses
    await local;

    expect(adapter.submitAction).toHaveBeenCalledTimes(1);
    expect(enqueue).not.toHaveBeenCalled();
    expect(flash).not.toHaveBeenCalled();
    expect(useGameStore.getState().gameState?.turn_number).toBe(2);
  });

  it("(d) keeps revision gating: an older-seq update merged after a newer one never wins", async () => {
    setDocumentHidden(true);
    const blocker = snapshot(1);
    const older = snapshot(10);
    const newer = snapshot(11);
    // seq order: blocker (animates) < older < newer; arrival order: newer, then older.
    const calls = [
      processRemoteUpdate(blocker, lifeEvent(), [logEntry("blocker")]),
      processRemoteUpdate(newer, lifeEvent(), [logEntry("newer")]),
      processRemoteUpdate(older, lifeEvent(), [logEntry("older")]),
    ];
    await vi.runAllTimersAsync();
    await Promise.all(calls);

    expect(useGameStore.getState().gameState?.turn_number).toBe(11);
    expect(useGameStore.getState().lastCommittedSeq).toBe(newer.seq);
    // History still reflects arrival order, nothing lost.
    expect(logLabels()).toEqual(["blocker", "newer", "older"]);
  });

  it("(d2) rewind targets follow the winning snapshot, and undefined never erases a published list", async () => {
    setDocumentHidden(true);
    const targets = [{ turn_number: 3, active_player: 1 }];
    const calls = [
      processRemoteUpdate(snapshot(1), lifeEvent(), [], undefined), // in flight
      processRemoteUpdate(snapshot(2), lifeEvent(), [], targets),
      processRemoteUpdate(snapshot(3), lifeEvent(), [], undefined),
    ];
    await vi.runAllTimersAsync();
    await Promise.all(calls);

    expect(useGameStore.getState().rewindTargets).toEqual(targets);
  });

  it("(d3) an older-seq update merged after a newer one does not replace the newer one's rewind targets", async () => {
    setDocumentHidden(true);
    const blocker = snapshot(1);
    const older = snapshot(2);
    const newer = snapshot(3);
    const newerTargets = [{ turn_number: 3, active_player: 1 }];
    const olderTargets = [{ turn_number: 2, active_player: 0 }];
    const calls = [
      processRemoteUpdate(blocker, lifeEvent(), [], undefined), // in flight
      processRemoteUpdate(newer, lifeEvent(), [], newerTargets),
      processRemoteUpdate(older, lifeEvent(), [], olderTargets),
    ];
    await vi.runAllTimersAsync();
    await Promise.all(calls);

    expect(useGameStore.getState().lastCommittedSeq).toBe(newer.seq);
    expect(useGameStore.getState().rewindTargets).toEqual(newerTargets);
  });

  it("does not publish rewind targets from a priority update that became stale before catch-up", async () => {
    const older = snapshot(1);
    const clearing = snapshot(2);
    const current = snapshot(3);
    const calls = [
      processRemoteUpdate(clearing, lifeEvent(), [], []),
      processRemoteUpdate(older, [{ type: "PriorityPassed", data: { player_id: 1 } }], [], [{ turn_number: 1, active_player: 1 }]),
      processRemoteUpdate(current, []),
    ];

    await vi.runAllTimersAsync();
    await Promise.all(calls);
    expect(useGameStore.getState().gameState).toBe(current.state);
    expect(useGameStore.getState().rewindTargets).toEqual([]);
  });

  it("rejects every coalesced caller together when the merged entry fails", async () => {
    setDocumentHidden(true);
    const boom = new Error("commit failed");
    const original = useGameStore.getState().commitEngineSnapshot;
    let n = 0;
    useGameStore.setState({
      commitEngineSnapshot: (snap, opts) => {
        if (++n === 2) throw boom;
        return original(snap, opts);
      },
    });

    const first = processRemoteUpdate(snapshot(1), lifeEvent(), []);
    const second = processRemoteUpdate(snapshot(2), lifeEvent(), []);
    const third = processRemoteUpdate(snapshot(3), lifeEvent(), []);
    const outcomes = Promise.allSettled([first, second, third]);
    await vi.runAllTimersAsync();

    const results = await outcomes;
    expect(results.map((r) => r.status)).toEqual(["fulfilled", "rejected", "rejected"]);
  });

  it("keeps hidden coalescing separate from a later visible arrival when the queue drains", async () => {
    const commits = recordCommits();
    const enqueue = vi.spyOn(useAnimationStore.getState(), "enqueueSteps");
    const first = processRemoteUpdate(snapshot(1), lifeEvent(-1));
    setDocumentHidden(true);
    const second = processRemoteUpdate(snapshot(2), lifeEvent(-2));
    const third = processRemoteUpdate(snapshot(3), lifeEvent(-3));
    setDocumentHidden(false);
    const fourth = processRemoteUpdate(snapshot(4), lifeEvent(-4));
    await vi.runAllTimersAsync();
    await Promise.all([first, second, third, fourth]);
    expect(commits).toEqual([1, 3, 4]);
    expect(enqueue).toHaveBeenCalledTimes(2);
    expect(lifeAmounts()).toEqual([-1, -2, -3, -4]);
    expect(isDispatchIdle()).toBe(true);
  });

  it("does not replace current rewind targets when a remote snapshot loses the revision gate", async () => {
    const older = snapshot(1);
    const newer = snapshot(2);
    const targets = [{ turn_number: 2, active_player: 0 }];
    useGameStore.getState().commitEngineSnapshot(newer);
    useGameStore.getState().setRewindTargets(targets);
    await processRemoteUpdate(older, lifeEvent(-3), [logEntry("older")],
      [{ turn_number: 1, active_player: 1 }]);
    expect(useGameStore.getState().lastCommittedSeq).toBe(newer.seq);
    expect(useGameStore.getState().rewindTargets).toEqual(targets);
    expect(logLabels()).toEqual(["older"]);
    expect(isDispatchIdle()).toBe(true);
  });

  it.each(["submitted action", "remote update"] as const)("plays a victory stinger for a winning teammate after a %s online", async (path) => {
    const stinger = vi.spyOn(audioManager, "playStinger").mockImplementation(() => undefined);
    const ending = snapshot(2);
    ending.state.players = buildPlayers([0, 1, 2, 3]);
    ending.state.waiting_for = { type: "GameOver", data: { winner: 1 } };
    ending.state.derived = { game_winners: [0, 1] };
    const events: GameEvent[] = [{ type: "GameOver", data: { winner: 1 } }];
    useGameStore.setState({ gameMode: "online" });

    const dispatch = () => {
      const adapter = {
        submitAction: vi.fn(async (): Promise<SubmitResult> => ({ events, log_entries: [] })),
        getSnapshot: vi.fn(async () => ending),
        dispose: vi.fn(),
      } as unknown as EngineAdapter;
      const start = snapshot(1);
      useGameStore.setState({ adapter, gameState: start.state, waitingFor: start.state.waiting_for });
      return dispatchAction(LOCAL_PREFERENCE, 0);
    };
    const updated = path === "remote update" ? processRemoteUpdate(ending, events) : dispatch();
    await vi.runAllTimersAsync();
    await updated;

    expect(stinger).toHaveBeenCalledExactlyOnceWith("victory");
  });

  it("plays neither result stinger for a spectator", async () => {
    const stinger = vi.spyOn(audioManager, "playStinger").mockImplementation(() => undefined);
    const fade = vi.spyOn(audioManager, "stopMusic").mockImplementation(() => undefined);
    const ending = snapshot(2);
    ending.state.waiting_for = { type: "GameOver", data: { winner: 0 } };
    ending.state.derived = { game_winners: [0] };
    useGameStore.setState({ gameMode: "spectate" });

    const updated = processRemoteUpdate(ending, [{ type: "GameOver", data: { winner: 0 } }]);
    await vi.runAllTimersAsync();
    await updated;

    expect(stinger).not.toHaveBeenCalled();
    expect(fade).toHaveBeenCalledOnce();
  });

  it("announces the viewer's shared team turn when a teammate is the representative", async () => {
    const banner = vi.spyOn(useUiStore.getState(), "flashTurnBanner");
    const next = snapshot(2);
    next.state.players = buildPlayers([0, { id: 1, turns_taken: 1 }, 2, 3]);
    next.state.active_player = 1;
    next.state.derived = { turn: { owner: { type: "Team", data: [0, 1] } } };
    useGameStore.setState({ gameMode: "ai" });

    const updated = processRemoteUpdate(next, [turnStarted(1)]);
    await vi.runAllTimersAsync();
    await updated;

    expect(banner).toHaveBeenCalledWith("YOUR TEAM'S TURN", 1, true, expect.any(Function));
  });

  it.each([
    ["an archenemy alone on their side", { active: 0, side: [0] }, true],
    ["another side's shared turn, after the seat that started it", { active: 3, side: [2, 3] }, false],
  ])("words the banner for %s", async (_name, { active, side }, mine) => {
    const banner = vi.spyOn(useUiStore.getState(), "flashTurnBanner");
    const next = snapshot(2);
    next.state.players = buildPlayers([0, 1, 2, 3].map((id) => ({ id, turns_taken: id === active ? 2 : 1 })));
    next.state.active_player = active;
    next.state.derived = { turn: { owner: { type: "Team", data: side } } };
    useGameStore.setState({ gameMode: "ai" });

    const updated = processRemoteUpdate(next, [turnStarted(active)]);
    await vi.runAllTimersAsync();
    await updated;

    expect(banner).toHaveBeenCalledExactlyOnceWith(turnBannerText(active, mine), 2, mine, expect.any(Function));
  });

  it("plays the end-game stinger for an accepted remote update only, not one the revision gate rejects", async () => {
    const stinger = vi.spyOn(audioManager, "playStinger").mockImplementation(() => undefined);
    const me = getPlayerId();
    const gameOver = (winner: number): GameEvent[] => [{ type: "GameOver", data: { winner } }];

    // Accepted: nothing newer is committed, so the pair lands and the stinger plays.
    const accepted = processRemoteUpdate(snapshot(1), gameOver(me), []);
    await vi.runAllTimersAsync();
    await accepted;
    expect(useGameStore.getState().gameState?.turn_number).toBe(1);
    expect(stinger).toHaveBeenCalledTimes(1);
    expect(stinger).toHaveBeenLastCalledWith("victory");

    // Superseded: a newer pair is already committed, so the gate rejects this one.
    const older = snapshot(2);
    const newer = snapshot(3);
    useGameStore.getState().commitEngineSnapshot(newer);
    stinger.mockClear();
    const superseded = processRemoteUpdate(older, gameOver(me), []);
    await vi.runAllTimersAsync();
    await superseded;
    expect(useGameStore.getState().lastCommittedSeq).toBe(newer.seq);
    expect(stinger).not.toHaveBeenCalled();
    expect(isDispatchIdle()).toBe(true);
  });

  it("a stale remote update skips the turn banner and animation steps; an accepted one plays them", async () => {
    const banner = vi.spyOn(useUiStore.getState(), "flashTurnBanner");
    const enqueue = vi.spyOn(useAnimationStore.getState(), "enqueueSteps");
    const me = getPlayerId();
    // Accepted: nothing newer is committed, so the banner shows and the step animates.
    const current = snapshot(1);
    current.state.active_player = me;
    const accepted = processRemoteUpdate(current, [turnStarted(me, 1), ...lifeEvent()], []);
    await vi.runAllTimersAsync();
    await accepted;
    expect(banner).toHaveBeenCalledTimes(1);
    expect(enqueue).toHaveBeenCalled();

    // Stale: a newer pair is already committed, so this one is a history-only batch.
    const older = snapshot(2);
    older.state.active_player = me;
    const newer = snapshot(3);
    useGameStore.getState().commitEngineSnapshot(newer);
    banner.mockClear();
    enqueue.mockClear();
    const stale = processRemoteUpdate(older, [turnStarted(me), ...lifeEvent()], []);
    await vi.runAllTimersAsync();
    await stale;
    expect(useGameStore.getState().lastCommittedSeq).toBe(newer.seq);
    expect(banner).not.toHaveBeenCalled();
    expect(enqueue).not.toHaveBeenCalled();
    expect(isDispatchIdle()).toBe(true);
  });
});
