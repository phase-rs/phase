import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  GameEvent,
  GameObject,
  GameState,
  StackEntry as StackEntryType,
} from "../../../adapter/types.ts";
import { nextSnapshotSeq } from "../../../adapter/types.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildLegalActionsResult, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { resetStackThroughput } from "../../../utils/stackThroughput.ts";
import { abandonPendingDispatches, processRemoteUpdate } from "../../../game/dispatch.ts";
import { TargetsIllegalAnnouncer } from "../TargetsIllegalAnnouncer.tsx";

const BOLT = 80;
const KAVU = 81;
const BOLT_OBJECT = 7;
const KAVU_OBJECT = 8;

const boltEntry = buildStackEntry({
  id: BOLT,
  source_id: BOLT_OBJECT,
  controller: 0,
  kind: { type: "Spell", data: { card_id: 70, ability: { targets: [] } } },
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
      ability: { targets: [] },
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

function exit(objectId: number): GameEvent {
  return { type: "ZoneChanged", data: { object_id: objectId, from: "Stack", to: "Graveyard" } };
}

function resolved(objectId: number): GameEvent {
  return { type: "StackResolved", data: { object_id: objectId, outcome: "AllTargetsIllegal" } };
}

function snapshot(gameState: GameState) {
  return { state: gameState, legalResult: buildLegalActionsResult(), seq: nextSnapshotSeq() };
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
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  resetStackThroughput();
  vi.restoreAllMocks();
}

beforeEach(() => {
  vi.useFakeTimers();
  resetAll();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
});

afterEach(() => {
  resetAll();
  vi.useRealTimers();
});

describe("TargetsIllegalAnnouncer across merged remote updates", () => {
  it("announces each merged failure once and in order", async () => {
    const initial = state([boltEntry, kavuEntry]);
    useGameStore.setState({ gameState: initial, events: [] });
    render(<TargetsIllegalAnnouncer />);

    const first = processRemoteUpdate(snapshot(initial), [
      { type: "LifeChanged", data: { player_id: 1, amount: -1 } },
    ], []);
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });

    const restoreHidden = hideDocument(true);
    try {
      const firstMerged = processRemoteUpdate(snapshot(state([kavuEntry])), [exit(BOLT), resolved(BOLT)], []);
      const secondMerged = processRemoteUpdate(snapshot(state([])), [exit(KAVU), resolved(KAVU)], []);

      await act(async () => { await vi.advanceTimersByTimeAsync(300); });
      await act(async () => { await Promise.all([first, firstMerged, secondMerged]); });
    } finally {
      restoreHidden();
    }

    expect(lines()).toEqual([
      "Lightning Bolt: all targets illegal",
      "Flametongue Kavu: all targets illegal",
    ]);
  });

  it("announces a spell cast and fizzled inside one merged update once, with no name", async () => {
    const initial = state([]);
    useGameStore.setState({ gameState: initial, events: [] });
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
      const fizzle = processRemoteUpdate(snapshot(state([])), [exit(BOLT), resolved(BOLT)], []);

      await act(async () => { await vi.advanceTimersByTimeAsync(300); });
      await act(async () => { await Promise.all([first, cast, fizzle]); });
    } finally {
      restoreHidden();
    }

    expect(lines()).toEqual(["All targets illegal"]);
  });
});
