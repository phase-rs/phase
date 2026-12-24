/**
 * Runtime regressions for CR 723.5 + CR 805.8 shared-team turn control on
 * teammate prompts (`UntapChoice`, `ChooseUntapSubset`, `ChooseDrawStepOrder`).
 *
 * In 4-player Two-Headed Giant (Team 0 = seats 0/1, Team 1 = seats 2/3), when
 * seat 2 controls Team 0 via Mindslaver (`active_player: 0`,
 * `turn_decision_controller: 2`), a prompt naming teammate seat 1 (e.g.
 * Vedalken Shackles `UntapChoice { player: 1 }`) has
 * `derived.unique_authorized_submitter === 2`. Seat 2 must see and answer the
 * prompt; seat 1 must not.
 */
import { cleanup, fireEvent, render, renderHook, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { WaitingFor } from "../../adapter/types";
import { TargetingOverlay } from "../../components/targeting/TargetingOverlay.tsx";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { useUiStore } from "../../stores/uiStore";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers } from "../../test/factories/gameStateFactory.ts";
import { getCanActForWaitingState, useCanActForWaitingState } from "../usePlayerId";

const dispatchActionMock = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("../../game/dispatch", async (importOriginal) => ({
  ...(await importOriginal<Record<string, unknown>>()),
  dispatchAction: dispatchActionMock,
}));

const SHACKLES_ID = 42;

const UNTAP_CHOICE_P1: WaitingFor = {
  type: "UntapChoice",
  data: { player: 1, candidates: [SHACKLES_ID] },
};

const UNTAP_SUBSET_P1: WaitingFor = {
  type: "ChooseUntapSubset",
  data: { player: 1, group: [50, 51], max: 1 },
};

const DRAW_ORDER_P1: WaitingFor = {
  type: "ChooseDrawStepOrder",
  data: { player: 1, candidates: [2, 3], ordered: [] },
};

function seedSharedTeamMindslaver(
  localSeat: number,
  waitingFor: WaitingFor,
) {
  const shackles = buildGameObject({
    id: SHACKLES_ID,
    name: "Vedalken Shackles",
    owner: 1,
    controller: 1,
    zone: "Battlefield",
    tapped: true,
    card_types: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
  });
  useGameStore.setState({
    gameMode: "online",
    gameState: buildGameState({
      active_player: 0,
      players: buildPlayers([0, 1, 2, 3]),
      priority_player: 2,
      turn_decision_controller: 2,
      waiting_for: waitingFor,
      objects: buildObjectMap(shackles),
      battlefield: [SHACKLES_ID],
      derived: {
        unique_authorized_submitter: 2,
      },
    }),
    waitingFor,
  });
  useMultiplayerStore.setState({ activePlayerId: localSeat, isSpectator: false });
  return dispatchActionMock.mockClear();
}

function UntapPromptHost() {
  const canAct = useCanActForWaitingState();
  return canAct ? <TargetingOverlay /> : null;
}

function canAct(): boolean {
  const { result } = renderHook(() => useCanActForWaitingState());
  expect(getCanActForWaitingState()).toBe(result.current);
  return result.current;
}

describe("useCanActForWaitingState — shared-team Mindslaver authorization (CR 723.5 + CR 805.8)", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    useUiStore.setState({ selectedCardIds: [] });
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useUiStore.setState({ selectedCardIds: [] });
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  it("lets Mindslaver controller P2 see and answer teammate P1's UntapChoice", () => {
    const dispatch = seedSharedTeamMindslaver(2, UNTAP_CHOICE_P1);
    expect(canAct()).toBe(true);

    render(<UntapPromptHost />);
    fireEvent.click(screen.getByRole("button", { name: "Keep tapped" }));

    expect(dispatch).toHaveBeenCalledWith({
      type: "ChooseUntap",
      data: { object_id: SHACKLES_ID, untap: false },
    });
  });

  it("hides teammate P1's UntapChoice from controlled seat P1", () => {
    seedSharedTeamMindslaver(1, UNTAP_CHOICE_P1);
    expect(canAct()).toBe(false);

    const { container } = render(<UntapPromptHost />);
    expect(container).toBeEmptyDOMElement();
  });

  it("authorizes Mindslaver controller P2 and blocks P1 on ChooseUntapSubset and ChooseDrawStepOrder", () => {
    for (const prompt of [UNTAP_SUBSET_P1, DRAW_ORDER_P1]) {
      seedSharedTeamMindslaver(2, prompt);
      expect(canAct()).toBe(true);

      seedSharedTeamMindslaver(1, prompt);
      expect(canAct()).toBe(false);
    }
  });
});
