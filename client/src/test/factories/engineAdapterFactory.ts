import { vi } from "vitest";

import type { EngineAdapter, EngineSnapshot, GameState, LocalCheckpoint, LocalGamePosition, PersistedGameState, UndoOutcome } from "../../adapter/types.ts";
import { nextSnapshotSeq, persistedGameStateView } from "../../adapter/types.ts";
import { buildGameState, buildLegalActionsResult } from "./gameStateFactory.ts";

const mockUndoWindows = new WeakMap<GameState, number>();

/**
 * Put `state` in the engine Undo window `undoWindow`, as if an irreversible
 * action had closed the earlier ones. The engine's window
 * (`GameState::undo_window`) is not part of the client's game state, so the
 * double keeps every other state in one open window, 0.
 */
export function setMockUndoWindow(state: GameState, undoWindow: number): GameState {
  mockUndoWindows.set(state, undoWindow);
  return state;
}

/** The engine Undo window the double reports for `state`. */
function mockUndoWindow(state: GameState): number {
  return mockUndoWindows.get(state) ?? 0;
}

/**
 * Serialize `state` as the engine's trusted capture does: its Undo window
 * travels in the bytes beside it (`TrustedGameStateEnvelope::undo_window`),
 * omitted while it is 0.
 */
export function mockTrustedExport(state: GameState): string {
  const undoWindow = mockUndoWindow(state);
  return JSON.stringify({ state, precast_shortcut_runtime: null, ...(undoWindow ? { undo_window: undoWindow } : {}) });
}

/** The game a restore of `persisted` installs, in the Undo window its bytes carry. */
export function mockRestoredState(persisted: PersistedGameState): GameState {
  const state = persistedGameStateView(persisted);
  return "state" in persisted && persisted.undo_window !== undefined
    ? setMockUndoWindow(state, persisted.undo_window)
    : state;
}

/** Test double for metadata supplied by the local WASM authority. */
export function mockLocalPosition(state: GameState, installation = "test-engine"): LocalGamePosition {
  const gameNumber = state.game_number ?? 1;
  const turnNumber = state.turn_number;
  const playable = (state.match_phase ?? "InGame") === "InGame"
    && !["GameOver", "BetweenGamesSideboard", "BetweenGamesChoosePlayDraw"].includes(state.waiting_for.type);
  return {
    installation,
    gameNumber,
    turnNumber,
    position: [installation, gameNumber, turnNumber, state.derived?.state_revision ?? 0].join(":"),
    scope: playable ? installation + ":" + gameNumber : null,
    resumable: state.match_phase !== "Completed" && state.waiting_for.type !== "GameOver",
    undoWindow: mockUndoWindow(state),
  };
}

export const buildEngineAdapterMock = (
  state = buildGameState(),
  overrides: Partial<EngineAdapter> = {},
) => {
  // Holder for the FINAL (post-override) adapter, so the default `getSnapshot`
  // below can delegate to whatever `getState` / `getLegalActions` the caller
  // ended up with. A holder (rather than a direct self-reference) keeps TS out
  // of circular inference.
  const ref: { current?: EngineAdapter } = {};

  const adapter = {
    initialize: vi.fn().mockResolvedValue(undefined),
    initializeGame: vi.fn().mockResolvedValue({ events: [] }),
    submitAction: vi.fn().mockResolvedValue({ events: [] }),
    getState: vi.fn().mockResolvedValue(state),
    getLegalActions: vi.fn().mockResolvedValue(buildLegalActionsResult()),
    /**
     * Default `getSnapshot` composes the adapter's OWN `getState` +
     * `getLegalActions` at call time, so a test that scripts either of those
     * (via `overrides`, or by reassigning them afterwards) gets a snapshot
     * consistent with its script for free — the same pair, read together.
     *
     * The seq comes from the real global counter, so a snapshot taken later in a
     * test always outranks one taken earlier and the store's revision gate
     * behaves exactly as it does in production. A test that needs a *stale*
     * snapshot overrides `getSnapshot` and supplies its own lower seq.
     */
    getSnapshot: vi.fn(async (): Promise<EngineSnapshot> => {
      const live = await ref.current!.getState();
      return {
        state: live,
        localPosition: mockLocalPosition(live),
        legalResult: await ref.current!.getLegalActions(),
        seq: nextSnapshotSeq(),
      };
    }),
    captureLocalCheckpoint: vi.fn<NonNullable<EngineAdapter["captureLocalCheckpoint"]>>(async (expected) => {
      const exported = await ref.current!.exportPersistenceState?.();
      if (!exported) return { kind: "stale" };
      const state = JSON.parse(exported) as PersistedGameState;
      // As the engine's capture: the position and Undo window of the game the
      // bytes hold, read in the same request.
      const context = mockLocalPosition(mockRestoredState(state));
      return expected !== undefined && context.position !== expected
        ? { kind: "stale" }
        : { kind: "captured", context, state };
    }),
    restoreState: vi.fn(),
    /**
     * Restores through `restoreState`, so a test that scripts the restore
     * scripts the undo too. A test about the engine refusing an ended game
     * scripts this itself.
     */
    undoToCheckpoint: vi.fn(async ({ state }: LocalCheckpoint): Promise<UndoOutcome> => {
      await ref.current!.restoreState(state);
      return { status: "restored" };
    }),
    getAiActionProposal: vi.fn().mockReturnValue(null),
    submitAiActionProposal: vi.fn().mockResolvedValue({ status: "stale", reason: "test" }),
    dispose: vi.fn(),
  } satisfies EngineAdapter;

  const merged = Object.assign(adapter, overrides);
  ref.current = merged;
  return merged;
};
