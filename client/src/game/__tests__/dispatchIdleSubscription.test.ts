import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameAction, SubmitResult } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { abandonPendingDispatches, dispatchAction, isDispatchIdle, subscribeDispatchIdle } from "../dispatch";

const pass: GameAction = { type: "PassPriority" };
const concede: GameAction = { type: "Concede", data: { player_id: 0 } };

function seed(submitAction: EngineAdapter["submitAction"]) {
  const state = buildGameState({ stack: [], players: [] });
  useGameStore.setState({
    adapter: buildEngineAdapterMock(state, { submitAction }),
    gameState: state,
    gameMode: "ai",
  });
}

let unsubscribe: () => void = () => {};
let previousAnimationSpeed: number;

/** Every idle reading the subscription delivered, read at notification time. */
function observeIdle(): boolean[] {
  const seen: boolean[] = [];
  unsubscribe = subscribeDispatchIdle(() => seen.push(isDispatchIdle()));
  return seen;
}

describe("subscribeDispatchIdle", () => {
  beforeEach(() => {
    previousAnimationSpeed = usePreferencesStore.getState().animationSpeedMultiplier;
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    abandonPendingDispatches();
    useGameStore.getState().reset();
  });

  afterEach(() => {
    unsubscribe();
    abandonPendingDispatches();
    useGameStore.getState().reset();
    usePreferencesStore.setState({ animationSpeedMultiplier: previousAnimationSpeed });
  });

  it("notifies busy when a dispatch starts and idle when it settles", async () => {
    let release!: (result: SubmitResult) => void;
    const submitAction = vi.fn<EngineAdapter["submitAction"]>(
      () => new Promise<SubmitResult>((resolve) => { release = resolve; }),
    );
    seed(submitAction);
    const seen = observeIdle();

    const done = dispatchAction(pass, 0);
    await vi.waitFor(() => expect(submitAction).toHaveBeenCalledTimes(1));
    expect(seen.length).toBeGreaterThan(0);
    expect(seen.at(-1)).toBe(false);

    release({ events: [] });
    await done;
    expect(isDispatchIdle()).toBe(true);
    expect(seen.at(-1)).toBe(true);
  });

  it("notifies idle when an abandon drains a queued dispatch", async () => {
    const submitAction = vi.fn<EngineAdapter["submitAction"]>(() => new Promise<SubmitResult>(() => {}));
    seed(submitAction);
    const seen = observeIdle();

    void dispatchAction(pass, 0);
    await vi.waitFor(() => expect(submitAction).toHaveBeenCalledTimes(1));
    void dispatchAction(concede, 0);
    expect(isDispatchIdle()).toBe(false);

    abandonPendingDispatches();
    expect(isDispatchIdle()).toBe(true);
    expect(seen.at(-1)).toBe(true);
  });

  it("stops notifying once unsubscribed", async () => {
    const seen = observeIdle();
    unsubscribe();
    seed(vi.fn<EngineAdapter["submitAction"]>().mockResolvedValue({ events: [] }));

    await dispatchAction(pass, 0);
    expect(seen).toEqual([]);
  });
});
