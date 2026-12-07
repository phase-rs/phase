/**
 * CR 117.4: a PassPriority answers the engine's current pass offer. When the
 * engine publishes a pass submission, the click is sent as that submission; with
 * no offer for the actor the click is dropped; an older engine that publishes no
 * offer keeps the plain action, bound to the prompt it was made against.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, GameAction } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import {
  buildGameState,
  buildLegalActionsResult,
  buildPassOffer,
  buildPriorityWaitingFor,
} from "../../test/factories/gameStateFactory";
import { dispatchAction } from "../dispatch";

const PASS = { type: "PassPriority" } as unknown as GameAction;

function priorityState(derived: Record<string, unknown>) {
  return buildGameState({
    waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }),
    priority_player: 0,
    stack: [],
    players: [],
    derived,
  } as never);
}

function install(state: ReturnType<typeof priorityState>, overrides: Partial<EngineAdapter> = {}) {
  const submitAction = vi.fn<EngineAdapter["submitAction"]>().mockResolvedValue({ events: [] });
  const submitInteraction = vi.fn<NonNullable<EngineAdapter["submitInteraction"]>>().mockResolvedValue({ events: [] });
  useGameStore.setState({
    adapter: buildEngineAdapterMock(state, { submitAction, submitInteraction, ...overrides }),
    gameState: state,
    waitingFor: state.waiting_for,
    legalActions: buildLegalActionsResult({ actions: [PASS] }).actions,
    gameMode: "ai",
  });
  return { submitAction, submitInteraction };
}

describe("dispatching a PassPriority against the engine's pass offer", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("sends the engine's own pass submission, not a bare action", async () => {
    const offer = buildPassOffer();
    const { submitAction, submitInteraction } = install(priorityState({ ...offer }));

    await dispatchAction(PASS, 0);

    expect(submitInteraction).toHaveBeenCalledTimes(1);
    expect(submitInteraction.mock.calls[0][0]).toEqual(offer.pass_submission);
    expect(submitAction).not.toHaveBeenCalled();
  });

  it("drops the click when the engine offers this actor no pass", async () => {
    const { submitAction, submitInteraction } = install(
      priorityState({ pass_destination: null, pass_submission: null }),
    );

    await dispatchAction(PASS, 0);

    expect(submitAction).not.toHaveBeenCalled();
    expect(submitInteraction).not.toHaveBeenCalled();
  });

  it("keeps the plain action against an older engine that publishes no offer", async () => {
    const { submitAction, submitInteraction } = install(priorityState({}));

    await dispatchAction(PASS, 0);

    expect(submitAction).toHaveBeenCalledTimes(1);
    expect(submitAction.mock.calls[0][0]).toEqual(PASS);
    expect(submitInteraction).not.toHaveBeenCalled();
  });

  it("never lets the automatic loop pass while Full Control is on", async () => {
    const offer = buildPassOffer();
    const { submitAction, submitInteraction } = install(priorityState({ ...offer }));
    useGameStore.setState({ autoPassRecommended: true });

    usePreferencesStore.setState({ priorityPassingMode: "FullControl" });
    await dispatchAction(PASS, 0, { automated: true } as never);
    expect(submitInteraction).not.toHaveBeenCalled();
    expect(submitAction).not.toHaveBeenCalled();
  });
});
