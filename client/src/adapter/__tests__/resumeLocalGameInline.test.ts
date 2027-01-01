import { describe, expect, it, vi } from "vitest";

import {
  resumeLocalGameInline,
  type GameAction,
  type LocalCaptureWire,
  type LocalGamePosition,
  type LocalRecoveryIntent,
  type LocalResumePreferences,
  type LocalResumeWireReply,
  type LocalSnapshotPair,
  type PlayerId,
  type RestoredStackAutomationPresentation,
} from "../types";
import { buildGameState, buildLegalActionsResult } from "../../test/factories/gameStateFactory";

const presentation: RestoredStackAutomationPresentation = {
  outcome: "noop",
  automatedResolutionCount: 0,
  omittedEventCount: 0,
  logEntries: [],
};

const position: LocalGamePosition = {
  installation: "installation",
  position: "installation:1:1:0",
  scope: "installation:1",
  resumable: true,
  gameNumber: 1,
  turnNumber: 1,
};

function snapshot(localPosition: LocalGamePosition | undefined = position): LocalSnapshotPair {
  return { state: buildGameState(), legalResult: buildLegalActionsResult(), localPosition };
}

const captured: LocalCaptureWire = { kind: "captured", context: position, json: "{}" };

interface RecoveryInput {
  intent: LocalRecoveryIntent;
  hasTrustedState: boolean;
  position: () => LocalGamePosition | null;
}

interface GameplayInput {
  viewerId: PlayerId;
  preferences: LocalResumePreferences;
  action: (actor: PlayerId, action: GameAction) => unknown;
}

interface AttemptOutcome {
  result?: LocalResumeWireReply;
  error?: unknown;
}

interface InlineOverrides {
  restore?: () => void;
  resume?: () => RestoredStackAutomationPresentation;
  snapshotAfterResume?: (position?: LocalGamePosition) => LocalSnapshotPair;
  eligibleCheckpoints?: () => number[];
  capture?: (expectedPosition: string) => LocalCaptureWire;
  clear?: () => void;
  recovery?: RecoveryInput;
  gameplay?: GameplayInput;
}

function run(overrides: InlineOverrides = {}) {
  const clear = vi.fn();
  const restore = vi.fn();
  let result: LocalResumeWireReply | undefined;
  let error: unknown;
  try {
    result = resumeLocalGameInline(
      overrides.restore ?? restore,
      overrides.resume ?? (() => presentation),
      overrides.snapshotAfterResume ?? (() => snapshot()),
      overrides.eligibleCheckpoints ?? (() => []),
      overrides.capture ?? (() => captured),
      overrides.clear ?? clear,
      overrides.recovery,
      overrides.gameplay,
    );
  } catch (thrown) {
    error = thrown;
  }
  return { result, error, clear, restore };
}

describe("resumeLocalGameInline", () => {
  it("clears the installed game once and rethrows the same error from resume", () => {
    const failure = new Error("Player-resource change is not representable for player PlayerId(0)");

    const outcome = run({ resume: () => { throw failure; } });

    expect(outcome.error).toBe(failure);
    expect(outcome.clear).toHaveBeenCalledOnce();
  });

  it("clears once and rethrows the same error when preference installation throws", () => {
    const failure = new Error("preference rejected");

    const outcome = run({
      gameplay: {
        viewerId: 0,
        preferences: { priorityPassingMode: "FullControl", phaseStops: [] },
        action: () => { throw failure; },
      },
    });

    expect(outcome.error).toBe(failure);
    expect(outcome.clear).toHaveBeenCalledOnce();
  });

  it("clears once and rethrows the same error when reading the snapshot throws", () => {
    const failure = new Error("snapshot read failed");

    const outcome = run({ snapshotAfterResume: () => { throw failure; } });

    expect(outcome.error).toBe(failure);
    expect(outcome.clear).toHaveBeenCalledOnce();
  });

  it("clears once and rethrows the missing-position refusal", () => {
    const outcome = run({ snapshotAfterResume: () => ({ ...snapshot(), localPosition: undefined }) });

    expect(outcome.error).toMatchObject({ message: "Local engine did not publish its installed position" });
    expect(outcome.clear).toHaveBeenCalledOnce();
  });

  it("clears once and rethrows the same error when the eligible checkpoint list throws", () => {
    const failure = new Error("eligible checkpoints failed");

    const outcome = run({ eligibleCheckpoints: () => { throw failure; } });

    expect(outcome.error).toBe(failure);
    expect(outcome.clear).toHaveBeenCalledOnce();
  });

  it("clears once and rethrows the same state-lost capture error", () => {
    const failure = new Error("NOT_INITIALIZED: capture_local_checkpoint lost the game");

    const outcome = run({ capture: () => { throw failure; } });

    expect(outcome.error).toBe(failure);
    expect(outcome.clear).toHaveBeenCalledOnce();
  });

  it("surfaces the original error when clear itself throws", () => {
    const failure = new Error("continuation refused");

    const clear = vi.fn(() => { throw new Error("clear refused"); });

    const outcome = run({ resume: () => { throw failure; }, clear });

    expect(clear).toHaveBeenCalledOnce();
    expect(outcome.error).toBe(failure);
  });

  it("clears when a resume without recovery is refused at restore", () => {
    const refusal = new Error("restore_game_state refused: undo is disabled in multiplayer sessions");

    const outcome = run({ restore: () => { throw refusal; } });

    expect(outcome.error).toBe(refusal);
    expect(outcome.clear).toHaveBeenCalledOnce();
  });

  it("does not clear when a recovery is refused at restore", () => {
    const refusal = new Error("Failed to restore GameState: refused");

    const outcome = run({
      restore: () => { throw refusal; },
      recovery: {
        intent: { installation: position.installation },
        hasTrustedState: true,
        position: () => { throw new Error("NOT_INITIALIZED: no game state"); },
      },
    });

    expect(outcome.error).toBe(refusal);
    expect(outcome.clear).not.toHaveBeenCalled();
  });

  it("does not clear when capture reports persistence failed", () => {
    const outcome = run({ capture: () => { throw new Error("serialization refused"); } });

    expect(outcome.error).toBeUndefined();
    expect(outcome.result).toMatchObject({
      persistence: { kind: "failed", message: "serialization refused" },
    });
    expect(outcome.clear).not.toHaveBeenCalled();
  });

  it.each([false, true])("clearing lets the next attempt restore again (recovery: %s)", (withRecovery) => {
    let installed: LocalGamePosition | null = null;
    let installs = 0;
    let refuseContinuation = true;
    const positionOf = () => {
      if (!installed) throw new Error("NOT_INITIALIZED: no game state");
      return installed;
    };
    const restore = vi.fn(() => {
      installs += 1;
      installed = { ...position, installation: `installed-${installs}` };
    });
    const clear = vi.fn(() => { installed = null; });
    const attempt = (): AttemptOutcome => {
      try {
        return {
          result: resumeLocalGameInline(
            restore,
            () => {
              if (refuseContinuation) {
                throw new Error("Player-resource change is not representable for player PlayerId(0)");
              }
              return presentation;
            },
            (live) => snapshot(live),
            () => [],
            () => captured,
            clear,
            withRecovery
              ? { intent: { installation: "bound-installation" }, hasTrustedState: true, position: positionOf }
              : undefined,
          ),
        };
      } catch (error) {
        return { error };
      }
    };

    const first = attempt();
    expect(first.error).toMatchObject({
      message: "Player-resource change is not representable for player PlayerId(0)",
    });
    expect(clear).toHaveBeenCalledOnce();
    expect(installed).toBeNull();

    refuseContinuation = false;
    const second = attempt();
    expect(second.error).toBeUndefined();
    expect(second.result).toMatchObject({ persistence: { kind: "captured" } });
    expect(restore).toHaveBeenCalledTimes(2);
    expect(installed).toMatchObject({ installation: "installed-2" });
  });
});
