import { act, cleanup, render, screen } from "@testing-library/react";
import type * as FramerMotion from "framer-motion";
import { StrictMode, type RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  GameEvent,
  GameObject,
  GameState,
  StackEntry as StackEntryType,
} from "../../../adapter/types.ts";
import { nextSnapshotSeq } from "../../../adapter/types.ts";
import { director } from "../../../animation/director.ts";
import { noteAdapterEvent } from "../../../animation/announcedEvents.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import {
  cutTargetsIllegalAnnouncements,
  endTargetsIllegalHolds,
  getTargetsIllegalCuesSnapshot,
  resetTargetsIllegalCues,
  targetsIllegalHoldFor,
} from "../../../animation/targetsIllegalCues.ts";
import { AnimationOverlay } from "../../animation/AnimationOverlay.tsx";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildLegalActionsResult, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { resetStackThroughput } from "../../../utils/stackThroughput.ts";
import { abandonPendingDispatches, dispatchAction, dispatchInteraction, processRemoteUpdate } from "../../../game/dispatch.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { TargetsIllegalAnnouncer } from "../TargetsIllegalAnnouncer.tsx";

const BOLT = 80;
const KAVU = 81;
// A spell is its own stack entry: the engine gives both the same id.
const BOLT_OBJECT = BOLT;
const KAVU_OBJECT = 8;
const containerRef: RefObject<HTMLDivElement | null> = { current: null };

vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof FramerMotion>()),
  useReducedMotion: () => false,
}));

const boltEntry = buildStackEntry({
  id: BOLT,
  source_id: BOLT_OBJECT,
  controller: 0,
  kind: { type: "Spell", data: { card_id: 70, ability: { targets: [{ Object: 150 }] } } },
});
const kavuEntry = buildStackEntry({
  id: KAVU,
  source_id: KAVU_OBJECT,
  controller: 0,
  kind: {
    type: "TriggeredAbility",
    data: {
      source_id: KAVU_OBJECT,
      source_name: "Flametongue Kavu",
      description: "When Flametongue Kavu enters, it deals 4 damage to target creature.",
      ability: { targets: [{ Object: 150 }] },
    },
  },
});

const objects: GameObject[] = [
  buildGameObject({ id: BOLT_OBJECT, card_id: 70, name: "Lightning Bolt", zone: "Stack", display_visible_to_viewer: true }),
  buildGameObject({ id: KAVU_OBJECT, card_id: 71, name: "Flametongue Kavu", zone: "Battlefield", display_visible_to_viewer: true }),
];

function state(stack: StackEntryType[]): GameState {
  return buildGameState({ objects: buildObjectMap(...objects), stack });
}

const boltExit: GameEvent = {
  type: "ZoneChanged",
  data: { object_id: BOLT_OBJECT, from: "Stack", to: "Graveyard" },
};

function resolved(objectId: number): GameEvent {
  return { type: "StackResolved", data: { object_id: objectId, outcome: "AllTargetsIllegal" } };
}

function snapshot(gameState: GameState) {
  return { state: gameState, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq() };
}

async function receive(gameState: GameState, events: GameEvent[] = []): Promise<void> {
  await act(async () => {
    await processRemoteUpdate(snapshot(gameState), events);
  });
}

const lines = () =>
  Array.from(screen.getByRole("status").querySelectorAll("span"), (line) => line.textContent);

function hideDocument(hidden: boolean): () => void {
  const prior = Object.getOwnPropertyDescriptor(document, "hidden");
  Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
  return () => {
    if (prior) Object.defineProperty(document, "hidden", prior);
    else Reflect.deleteProperty(document, "hidden");
  };
}

function resetAll(): void {
  cleanup();
  abandonPendingDispatches();
  cancelPresentationTails();
  resetTargetsIllegalCues();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  resetStackThroughput();
  vi.restoreAllMocks();
}

beforeEach(() => {
  vi.useFakeTimers();
  resetAll();
  usePreferencesStore.setState({
    animationSpeedMultiplier: 1,
    cardAnimationStyle: "classic",
    vfxQuality: "minimal",
  });
});

afterEach(() => {
  resetAll();
  vi.useRealTimers();
});

describe("TargetsIllegalAnnouncer across remote updates", () => {
  it("retains a superseded failure in history without speaking it", async () => {
    const superseded = snapshot(state([]));
    await receive(state([boltEntry]));
    render(<TargetsIllegalAnnouncer />);
    const failure = resolved(BOLT);

    await act(async () => {
      await processRemoteUpdate(superseded, [failure]);
    });

    expect(useGameStore.getState().eventHistory).toEqual([failure]);
    expect(useGameStore.getState().gameState?.stack).toEqual([boltEntry]);
    expect(lines()).toEqual([]);
  });

  describe.each([
    { route: "an action", submit: () => dispatchAction({ type: "PassPriority" }, 0) },
    { route: "an interaction", submit: () => dispatchInteraction({} as never, 0) },
    { route: "a dialog's own dispatch", submit: () => useGameStore.getState().dispatch({ type: "PassPriority" }) },
  ])("the reply to $route", ({ submit }) => {
    it.each([
      { when: "is current", spoken: ["Lightning Bolt: all targets illegal"] },
      // ws-adapter.ts answers a reply older than its cached board this way.
      { when: "is stale", stale: true, spoken: [] },
      { when: "is overtaken by a disconnect while its board is read", disconnect: true, spoken: [] },
    ])("$when: history keeps the failure and $spoken.length line(s) are spoken", async ({ stale, disconnect, spoken }) => {
      usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      await receive(state([boltEntry]));
      render(<TargetsIllegalAnnouncer />);
      const failure = resolved(BOLT);
      const reply = vi.fn().mockResolvedValue({
        events: [failure], ...(stale ? { delivery: "advanced", stale: true } : {}),
      });
      const newer = snapshot(state([kavuEntry]));
      useGameStore.setState({
        adapter: buildEngineAdapterMock(state([boltEntry]), {
          submitAction: reply,
          submitInteraction: reply,
          getSnapshot: vi.fn(async () => {
            if (disconnect) noteAdapterEvent({ type: "reconnecting" });
            return newer;
          }),
        }),
        gameMode: "online",
        waitingFor: null,
      });

      await act(async () => {
        const settled = submit();
        await vi.advanceTimersByTimeAsync(2000);
        await settled;
      });

      expect(reply).toHaveBeenCalledTimes(1);
      expect(useGameStore.getState().lastCommittedSeq, "the board is accepted").toBe(newer.seq);
      expect(useGameStore.getState().eventHistory).toEqual([failure]);
      expect(lines()).toEqual(spoken);
    });
  });

  it.each([
    { cause: "a disconnect", overtake: () => noteAdapterEvent({ type: "opponentDisconnected" }), spoken: [] },
    { cause: "an undo", overtake: () => useGameStore.setState({ pendingUndoId: 1 }), spoken: [] },
    { cause: "a skip", overtake: () => director.skip("all"), spoken: ["Lightning Bolt: all targets illegal"] },
  ])("during the failed card's exit, $cause leaves $spoken.length line(s) at the commit", async ({ overtake, spoken }) => {
    usePreferencesStore.setState({ vfxQuality: "full" });
    await receive(state([boltEntry]));
    render(
      <>
        <div data-stack-entry={BOLT} ref={(card) => {
          if (card) card.getBoundingClientRect = () => new DOMRect(100, 100, 80, 120);
        }} />
        <AnimationOverlay containerRef={containerRef} />
        <TargetsIllegalAnnouncer />
      </>,
    );
    const failed = snapshot(state([]));
    let run!: Promise<void>;
    await act(async () => {
      run = processRemoteUpdate(failed, [boltExit, resolved(BOLT)]);
      await vi.advanceTimersByTimeAsync(50);
    });
    expect(useGameStore.getState().lastCommittedSeq, "the exit is still playing").toBeLessThan(failed.seq);
    act(overtake);
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); await run; });

    expect(useGameStore.getState().lastCommittedSeq).toBe(failed.seq);
    expect(useGameStore.getState().eventHistory).toEqual([boltExit, resolved(BOLT)]);
    expect(lines()).toEqual(spoken);
  });

  it("keeps an overtaken failure unspoken when a newer update merges with it", async () => {
    const initial = state([boltEntry, kavuEntry]);
    await receive(initial);
    render(<TargetsIllegalAnnouncer />);
    const first = processRemoteUpdate(snapshot(initial), [
      { type: "LifeChanged", data: { player_id: 1, amount: -1 } },
    ], []);
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });

    const restoreHidden = hideDocument(true);
    let merged: Promise<unknown>;
    try {
      const overtaken = processRemoteUpdate(snapshot(state([kavuEntry])), [boltExit, resolved(BOLT)], []);
      // A direct reply shows a newer board while the update waits.
      act(() => { useGameStore.getState().commitEngineSnapshot(snapshot(state([kavuEntry]))); });
      merged = Promise.all([overtaken, processRemoteUpdate(snapshot(state([])), [resolved(KAVU)], [])]);
    } finally {
      restoreHidden();
    }
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    await act(async () => { await Promise.all([first, merged]); });

    expect(useGameStore.getState().eventHistory).toEqual(expect.arrayContaining([resolved(BOLT), resolved(KAVU)]));
    expect(lines()).toEqual(["Flametongue Kavu: all targets illegal"]);
  });

  it("keeps a failure unspoken when the connection drops between its arrival and its board", async () => {
    await receive(state([boltEntry]));
    render(<TargetsIllegalAnnouncer />);
    const events = [resolved(BOLT)];
    noteAdapterEvent({ type: "gameStateUpdated", events });
    noteAdapterEvent({ type: "disconnected" });
    await receive(state([]), events);
    expect(useGameStore.getState().eventHistory).toEqual(events);
    expect(lines()).toEqual([]);
  });

  it("speaks a reply once when a resumed native game also delivers it as an update", async () => {
    await receive(state([boltEntry]));
    render(<TargetsIllegalAnnouncer />);
    const events = [resolved(BOLT)];
    const board = snapshot(state([]));
    act(() => { useGameStore.getState().commitEngineSnapshot(board, { events }); });
    await act(async () => { await processRemoteUpdate(board, events); });
    expect(lines()).toEqual(["Lightning Bolt: all targets illegal"]);
  });

  it("after a disconnect, a merged catch-up speaks only the failure that arrived later", async () => {
    const initial = state([boltEntry, kavuEntry]);
    await receive(initial);
    render(<TargetsIllegalAnnouncer />);
    const first = processRemoteUpdate(snapshot(initial), [
      { type: "LifeChanged", data: { player_id: 1, amount: -1 } },
    ], []);
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });

    const restoreHidden = hideDocument(true);
    let merged: Promise<unknown>;
    try {
      const before = processRemoteUpdate(snapshot(state([kavuEntry])), [boltExit, resolved(BOLT)], []);
      noteAdapterEvent({ type: "opponentDisconnected" });
      merged = Promise.all([before, processRemoteUpdate(snapshot(state([])), [resolved(KAVU)], [])]);
    } finally {
      restoreHidden();
    }
    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    await act(async () => { await Promise.all([first, merged]); });

    expect(lines()).toEqual(["Flametongue Kavu: all targets illegal"]);
  });

  it("names a failure from its preceding accepted board even if React batches the commits", async () => {
    const view = <StrictMode><TargetsIllegalAnnouncer /></StrictMode>;
    const { rerender } = render(view);

    await act(async () => {
      await processRemoteUpdate(snapshot(state([boltEntry])), []);
      await processRemoteUpdate(snapshot(state([])), [resolved(BOLT)]);
    });

    expect(lines()).toEqual(["Lightning Bolt: all targets illegal"]);
    rerender(<StrictMode><TargetsIllegalAnnouncer /></StrictMode>);
    expect(lines()).toEqual(["Lightning Bolt: all targets illegal"]);
  });

  it("announces each hidden catch-up failure once and in order", async () => {
    await receive(state([boltEntry, kavuEntry]));
    const { rerender } = render(<StrictMode><TargetsIllegalAnnouncer /></StrictMode>);

    const restoreHidden = hideDocument(true);
    try {
      await receive(state([]), [boltExit, resolved(BOLT), resolved(KAVU)]);
    } finally {
      restoreHidden();
    }

    rerender(<StrictMode><TargetsIllegalAnnouncer /></StrictMode>);
    expect(lines()).toEqual([
      "Lightning Bolt: all targets illegal",
      "Flametongue Kavu: all targets illegal",
    ]);
  });

  it.each(["skip", "undo", "disconnect", "hidden tab"] as const)(
    "keeps a naturally ended cue's text until a same-session %s, then speaks the next failure",
    async (cause) => {
      await receive(state([boltEntry]));
      render(
        <>
          <div data-stack-entry={BOLT} ref={(card) => {
            if (card) card.getBoundingClientRect = () => new DOMRect(100, 100, 80, 120);
          }} />
          <AnimationOverlay containerRef={containerRef} />
          <TargetsIllegalAnnouncer />
        </>,
      );
      const generation = useGameStore.getState().gameSessionGeneration;

      await receive(state([]), [resolved(BOLT)]);
      expect(targetsIllegalHoldFor(BOLT)).toBeDefined();
      expect(lines()).toEqual(["Lightning Bolt: all targets illegal"]);

      act(() => endTargetsIllegalHolds());
      expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
      expect(lines()).toEqual(["Lightning Bolt: all targets illegal"]);

      act(() => {
        if (cause === "skip") director.skip("all");
        else if (cause === "undo") useGameStore.setState({ pendingUndoId: 1 });
        else if (cause === "disconnect") cutTargetsIllegalAnnouncements();
        else {
          const restoreHidden = hideDocument(true);
          try {
            document.dispatchEvent(new Event("visibilitychange"));
          } finally {
            restoreHidden();
          }
        }
      });
      expect(useGameStore.getState().gameSessionGeneration).toBe(generation);
      expect(lines()).toEqual([]);

      if (cause === "undo") act(() => useGameStore.setState({ pendingUndoId: null }));
      await receive(state([kavuEntry]));
      await receive(state([]), [resolved(KAVU)]);
      expect(lines()).toEqual(["Flametongue Kavu: all targets illegal"]);
    },
  );

  it("announces each merged failure once and in order", async () => {
    const initial = state([boltEntry, kavuEntry]);
    await receive(initial);
    render(<TargetsIllegalAnnouncer />);

    const first = processRemoteUpdate(snapshot(initial), [
      { type: "LifeChanged", data: { player_id: 1, amount: -1 } },
    ], []);
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });

    const merged = (() => {
      const restoreHidden = hideDocument(true);
      try {
        return Promise.all([
          processRemoteUpdate(snapshot(state([kavuEntry])), [boltExit, resolved(BOLT)], []),
          processRemoteUpdate(snapshot(state([])), [resolved(KAVU)], []),
        ]);
      } finally {
        restoreHidden();
      }
    })();

    await act(async () => { await vi.advanceTimersByTimeAsync(300); });
    await act(async () => { await Promise.all([first, merged]); });

    expect(lines()).toEqual([
      "Lightning Bolt: all targets illegal",
      "Flametongue Kavu: all targets illegal",
    ]);
  });

  it("announces a spell cast and fizzled inside one merged update once, with no name", async () => {
    const initial = state([]);
    await receive(initial);
    render(<TargetsIllegalAnnouncer />);

    const first = processRemoteUpdate(snapshot(initial), [
      { type: "LifeChanged", data: { player_id: 1, amount: -1 } },
    ], []);
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });

    const restoreHidden = hideDocument(true);
    try {
      const cast = processRemoteUpdate(snapshot(state([boltEntry])), [
        { type: "SpellCast", data: { card_id: 70, controller: 0, object_id: BOLT } },
        { type: "ZoneChanged", data: { object_id: BOLT_OBJECT, from: "Hand", to: "Stack" } },
      ], []);
      const fizzle = processRemoteUpdate(snapshot(state([])), [boltExit, resolved(BOLT)], []);

      await act(async () => { await vi.advanceTimersByTimeAsync(300); });
      await act(async () => { await Promise.all([first, cast, fizzle]); });
    } finally {
      restoreHidden();
    }

    expect(lines()).toEqual(["All targets illegal"]);
  });
});
