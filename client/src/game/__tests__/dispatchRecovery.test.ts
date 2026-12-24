import { beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameAction } from "../../adapter/types";
import { AdapterError, AdapterErrorCode } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { dispatchAction, isDispatchIdle, replaysAfterRecovery } from "../dispatch";

const attemptStateRehydrate = vi.fn<(fence?: () => void) => Promise<boolean>>();
const notifyEngineLost = vi.fn();
vi.mock("../engineRecovery", () => ({
  notifyEngineLost: (...args: unknown[]) => notifyEngineLost(...args),
  attemptStateRehydrate: (fence?: () => void) => attemptStateRehydrate(fence),
  isEnginePanic: () => false,
  routePanic: vi.fn(async () => {}),
}));

const state = buildGameState({ stack: [], players: [] });
const pass = { type: "PassPriority", data: {} } as unknown as GameAction;
const lost = () => new AdapterError(AdapterErrorCode.STATE_LOST, "engine state lost", true);

describe("dispatch after a lost engine", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    attemptStateRehydrate.mockResolvedValue(true);
  });

  it("never replays the old action once recovery has restored a trusted save", async () => {
    const submitAction = vi.fn<EngineAdapter["submitAction"]>().mockRejectedValue(lost());
    const adapter = buildEngineAdapterMock(state, { submitAction });
    useGameStore.setState({ adapter, gameState: state, gameMode: "ai" });

    await dispatchAction(pass, 0);

    // The trusted save can sit at a different decision than the one the click
    // was made against, so the pass is not submitted a second time.
    expect(submitAction).toHaveBeenCalledOnce();
    expect(attemptStateRehydrate).toHaveBeenCalledOnce();
    expect(notifyEngineLost).not.toHaveBeenCalled();
    expect(isDispatchIdle()).toBe(true);
  });

  it("fences the queue it runs in when recovery commits", async () => {
    const submitAction = vi.fn<EngineAdapter["submitAction"]>().mockRejectedValue(lost());
    const adapter = buildEngineAdapterMock(state, { submitAction });
    useGameStore.setState({ adapter, gameState: state, gameMode: "ai" });

    await dispatchAction(pass, 0);

    expect(attemptStateRehydrate.mock.calls[0][0]).toBeTypeOf("function");
  });

  it("does not re-read the snapshot after a recovery during getSnapshot", async () => {
    const getSnapshot = vi.fn<EngineAdapter["getSnapshot"]>().mockRejectedValue(lost());
    const adapter = buildEngineAdapterMock(state, { getSnapshot });
    useGameStore.setState({ adapter, gameState: state, gameMode: "ai" });

    await dispatchAction(pass, 0);

    expect(getSnapshot).toHaveBeenCalledOnce();
    expect(adapter.submitAction).toHaveBeenCalledOnce();
  });
});

describe("which actions a recovery sends again on the restored board", () => {
  it("never sends a one-shot priority-mode pick again, since a newer pick may have replaced it", () => {
    for (const mode of ["Standard", "SkipLowUseWindows", "AutoPass", "FullControl"] as const) {
      expect(replaysAfterRecovery({ type: "SetPriorityPassingMode", data: { mode } })).toBe(false);
    }
  });

  it("still sends an ordinary action again", () => {
    expect(replaysAfterRecovery(pass)).toBe(true);
  });
});
