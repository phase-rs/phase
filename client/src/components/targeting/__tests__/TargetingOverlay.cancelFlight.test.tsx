import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameEvent, LocalMutationResult } from "../../../adapter/types";
import { director } from "../../../animation/director";
import type { AnimationStep } from "../../../animation/types";
import { abandonPendingDispatches } from "../../../game/dispatch";
import { useGameStore } from "../../../stores/gameStore";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { buildEngineAdapterMock, mockLocalPosition } from "../../../test/factories/engineAdapterFactory";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory";
import { buildGameState } from "../../../test/factories/gameStateFactory";
import { TargetingOverlay } from "../TargetingOverlay.tsx";

vi.mock("../../../services/gamePersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../services/gamePersistence")>(),
  loadCheckpoints: vi.fn().mockResolvedValue([]),
  saveCheckpoints: vi.fn().mockResolvedValue(undefined),
  saveOwnedLocalGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGame: vi.fn().mockResolvedValue(undefined),
  saveAuthoritativeGameStrict: vi.fn().mockResolvedValue(undefined),
}));

const MEMNITE = 7;

/** A cast waiting on its sacrifice cost: the overlay's Cancel backs out of it. */
function sacrificeCostState() {
  return buildGameState({
    objects: buildObjectMap(buildGameObject({
      id: MEMNITE,
      card_id: MEMNITE,
      name: "Memnite",
      // A sacrifice cost's choices are battlefield permanents
      // (`isBattlefieldCostChoice`); a Hand object yields no board choice and
      // the overlay renders nothing.
      zone: "Battlefield",
      display_visible_to_viewer: true,
    })),
    waiting_for: {
      type: "PayCost",
      data: {
        player: 0,
        kind: { type: "Sacrifice" },
        choices: [MEMNITE],
        count: 1,
        min_count: 0,
        resume: {
          type: "Spell",
          Spell: {
            object_id: 5,
            card_id: 10,
            ability: { targets: [] },
            cost: { type: "NoCost" },
          },
        },
      },
    },
  });
}

/** CR 733.1: the cancelled spell returns to its origin zone. */
const CANCELLED: GameEvent = {
  type: "SpellCastCancelled",
  data: { player_id: 0, object_id: MEMNITE, returned_to: "Hand" },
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
      objects: buildObjectMap(buildGameObject({
        id: MEMNITE,
        card_id: MEMNITE,
        name: "Memnite",
        zone: "Hand",
        display_visible_to_viewer: true,
      })),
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
    expect(played[0][0]?.duration).toBe(0);
    expect(played[0][0]?.effects[0]?.boardFlightPacing).toBe(1);
  });
});
