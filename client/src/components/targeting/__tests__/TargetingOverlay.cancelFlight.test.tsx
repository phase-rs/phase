import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameEvent, LocalMutationResult } from "../../../adapter/types";
import { director } from "../../../animation/director";
import type { AnimationStep } from "../../../animation/types";
import { abandonPendingDispatches } from "../../../game/dispatch";
import { useGameStore } from "../../../stores/gameStore";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { cardFlightSpecFor } from "../../animation/cardVfx/cardFlightSpecs.ts";
import { buildEngineAdapterMock, mockLocalPosition } from "../../../test/factories/engineAdapterFactory";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory";
import { buildGameState, buildPendingCast, buildStackEntry } from "../../../test/factories/gameStateFactory";
import { TargetingOverlay } from "../TargetingOverlay.tsx";

vi.mock("../../../services/gamePersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../services/gamePersistence")>(),
  loadCheckpoints: vi.fn().mockResolvedValue([]),
  saveCheckpoints: vi.fn().mockResolvedValue(undefined),
  saveOwnedLocalGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGameStrict: vi.fn().mockResolvedValue(undefined),
}));

const SPARK_HARVEST = 5;
const MEMNITE = 7;

/** Spark Harvest — {B} Sorcery: “As an additional cost to cast this spell,
 *  sacrifice a creature or pay {3}{B}. Destroy target creature or planeswalker.”
 *  Object 5 is the spell being cast; Memnite is the battlefield creature offered
 *  for the sacrifice. */
function sparkHarvest(zone: "Hand" | "Stack") {
  return buildGameObject({
    id: SPARK_HARVEST,
    card_id: SPARK_HARVEST,
    name: "Spark Harvest",
    zone,
    display_visible_to_viewer: true,
    card_types: { supertypes: [], core_types: ["Sorcery"], subtypes: [] },
  });
}

/** Memnite — {0} Artifact Creature — Construct 1/1. */
function memnite() {
  return buildGameObject({
    id: MEMNITE,
    card_id: MEMNITE,
    name: "Memnite",
    // A sacrifice cost's choices are battlefield permanents
    // (`isBattlefieldCostChoice`); a Hand object yields no board choice and
    // the overlay renders nothing.
    zone: "Battlefield",
    display_visible_to_viewer: true,
    card_types: { supertypes: [], core_types: ["Artifact", "Creature"], subtypes: ["Construct"] },
  });
}

/** A cast waiting on its sacrifice cost: the overlay's Cancel backs out of it. */
function sacrificeCostState() {
  return buildGameState({
    objects: buildObjectMap(
      // CR 601.2a: the object's zone stays its origin until finalize; the stack
      // entry is the announcement of the spell.
      sparkHarvest("Hand"),
      memnite(),
    ),
    stack: [buildStackEntry({ id: SPARK_HARVEST, source_id: SPARK_HARVEST, controller: 0 })],
    has_pending_cast: true,
    pending_cast: buildPendingCast({ object_id: SPARK_HARVEST, card_id: SPARK_HARVEST }),
    waiting_for: {
      type: "PayCost",
      data: {
        player: 0,
        kind: { type: "Sacrifice" },
        choices: [MEMNITE],
        count: 1,
        min_count: 1,
        resume: {
          type: "SpellCost",
          Spell: {
            object_id: SPARK_HARVEST,
            card_id: SPARK_HARVEST,
            ability: { targets: [] },
            cost: { type: "Cost", shards: ["Black"], generic: 0 },
          },
          cost: {
            type: "Sacrifice",
            target: { type: "Typed", type_filters: ["Creature"], controller: null, properties: [] },
            count: 1,
          },
          source: { Additional: "Printed" },
        },
      },
    },
  });
}

/** CR 733.1: the cancelled Spark Harvest spell (object 5) returns to its origin
 *  hand; Memnite was only offered as the sacrifice cost and stays on the battlefield. */
const CANCELLED: GameEvent = {
  type: "SpellCastCancelled",
  data: { player_id: 0, object_id: SPARK_HARVEST, returned_to: "Hand" },
};

afterEach(() => {
  cleanup();
  abandonPendingDispatches();
  vi.restoreAllMocks();
  useGameStore.getState().reset();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
});

describe("TargetingOverlay Cancel reaches the animation pipeline", () => {
  it("normalizes the SpellCastCancelled event for the Cancel button", async () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    useGameStore.getState().reset();
    const initial = sacrificeCostState();
    const advanced = buildGameState({
      objects: buildObjectMap(sparkHarvest("Hand"), memnite()),
      turn_number: 2,
    });
    const before = mockLocalPosition(initial);
    const after = mockLocalPosition(advanced);
    const mutateLocal = vi.fn<NonNullable<EngineAdapter["mutateLocal"]>>();
    const adapter = buildEngineAdapterMock(initial, {
      mutateLocal,
      captureLocalCheckpoint: vi.fn().mockResolvedValue({ kind: "captured", context: after, state: { state: advanced } }),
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
    await useGameStore.getState().resumeGame("targeting-cancel-flight", adapter, { state: initial });
    adapter.getState.mockResolvedValue(advanced);
    const pair = await adapter.getSnapshot();
    const receipt: LocalMutationResult = {
      kind: "completed",
      before,
      after,
      outcome: { status: "applied", result: { events: [CANCELLED], log_entries: [] } },
      pair: { kind: "read", snapshot: pair },
    };
    mutateLocal.mockImplementationOnce(async (_request, admission) => {
      admission.posted();
      admission.settled(receipt);
      return receipt;
    });
    const played: AnimationStep[][] = [];
    const play = vi.spyOn(director, "play").mockImplementation(async ({ steps }) => {
      played.push([...steps]);
    });

    const committedBefore = useGameStore.getState().lastCommittedSeq;
    render(<TargetingOverlay />);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    });

    await vi.waitFor(() => expect(play).toHaveBeenCalled());
    await vi.waitFor(() => expect(useGameStore.getState().lastCommittedSeq).toBeGreaterThan(committedBefore));
    expect(mutateLocal).toHaveBeenCalledOnce();
    expect(played.flat().flatMap(({ effects }) => effects.map(({ event }) => event))).toContainEqual(CANCELLED);
    // Presentation-only after the commit: no step wait to hold the next input.
    const step = played[0]![0]!;
    expect(step.duration).toBe(0);
    expect(step.effects[0]?.boardFlightPacing).toBe(1);
    // The return flight is the cancelled spell, Spark Harvest — not the Memnite
    // offered as the sacrifice cost.
    const stepEvents = step.effects.map(({ event }) => event);
    expect(stepEvents).toEqual([CANCELLED]);
    const flight = cardFlightSpecFor(CANCELLED, {
      pre: initial,
      post: advanced,
      pace: step.effects[0]?.boardFlightPacing ?? 0,
      owningStepMs: step.duration,
      snapshotSeq: 1,
      stepEvents,
    });
    expect(flight).toMatchObject({
      kind: "flight",
      objectId: SPARK_HARVEST,
      sourceId: SPARK_HARVEST,
      route: { from: "Stack", to: "Hand", ownerId: 0 },
      returnsCancelledCast: true,
    });
    expect(flight?.startFace).toMatchObject({ cardName: "Spark Harvest" });
    expect(flight?.endFace).toMatchObject({ cardName: "Spark Harvest" });
    expect(flight?.objectId).not.toBe(MEMNITE);
    // Memnite stays on the battlefield and gets no flight of its own.
    expect(advanced.objects[String(MEMNITE)]?.zone).toBe("Battlefield");
  });
});
