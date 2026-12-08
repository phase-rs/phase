/**
 * Runtime tests for `useTurnStatus` — the single source for "whose turn / who
 * must act / why" presentation. Drives the real Zustand stores (no mocks) so
 * the composed authorities (`waitingPlayer`, `useCanActForWaitingState`,
 * `usePlayerId`) run exactly as in production.
 *
 * The load-bearing assertions are the SEPARATION cases: turn ownership
 * (`isMyTurn`, raw seat) must stay independent of decision authority
 * (`canIActNow`), so an opponent holding priority during my turn, and a
 * turn-control (Mindslaver) seat, both report correctly.
 */
import { renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { DecisionBinding, Phase, StackEntry, WaitingFor } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import {
  buildFormatConfig,
  buildGameState,
  buildPlayers,
  buildStackEntry,
  recommendedPassView,
} from "../../test/factories/gameStateFactory";
import { useTurnStatus } from "../useTurnStatus";

interface Overrides {
  active_player?: number;
  turn_decision_controller?: number;
  phase?: Phase;
  stack?: StackEntry[];
}

function createGameState(o: Overrides = {}) {
  return buildGameState({
    active_player: o.active_player ?? 0,
    phase: o.phase ?? "PreCombatMain",
    priority_player: o.active_player ?? 0,
    next_object_id: 100,
    stack: o.stack ?? [],
    turn_decision_controller: o.turn_decision_controller ?? (o.active_player ?? 0),
  });
}

/** A non-empty stack: one entry is enough for the `Priority` sub-branch. */
const ONE_STACK_ENTRY = [buildStackEntry({ id: 50 })];

function setup(opts: {
  seat: number;
  waitingFor: WaitingFor;
  state?: Overrides;
  spectate?: boolean;
}) {
  useGameStore.setState({
    gameMode: opts.spectate ? "spectate" : "online",
    gameState: createGameState(opts.state),
    waitingFor: opts.waitingFor,
  });
  useMultiplayerStore.setState({
    activePlayerId: opts.seat,
    isSpectator: opts.spectate ?? false,
  });
}

describe("useTurnStatus", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });
  afterEach(() => {
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  it("my priority on an empty main-phase stack: actionable, reason is the main-phase window", () => {
    setup({ seat: 0, waitingFor: { type: "Priority", data: { player: 0 } }, state: { active_player: 0 } });
    const { result } = renderHook(() => useTurnStatus());
    expect(result.current.isMyTurn).toBe(true);
    expect(result.current.canIActNow).toBe(true);
    expect(result.current.waitingSeatId).toBe(0);
    expect(result.current.waitingOnOpponent).toBe(false);
    expect(result.current.reason?.id).toBe("priorityMain");
  });

  it("separates turn from priority: opponent holds priority during MY turn", () => {
    // active_player = 0 (my turn), but seat 1 holds the priority window with a
    // spell on the stack — I am waiting on them even though it is my turn.
    setup({
      seat: 0,
      waitingFor: { type: "Priority", data: { player: 1 } },
      state: { active_player: 0, stack: ONE_STACK_ENTRY },
    });
    const { result } = renderHook(() => useTurnStatus());
    expect(result.current.isMyTurn).toBe(true); // still my turn
    expect(result.current.canIActNow).toBe(false); // but not my decision
    expect(result.current.waitingSeatId).toBe(1);
    expect(result.current.waitingOnOpponent).toBe(true);
    expect(result.current.reason?.id).toBe("respondingToStack");
  });

  it("turn control (Mindslaver): isMyTurn is false but I am the authorized actor", () => {
    // active_player = 1 (the victim's turn); I (seat 0) am the controller.
    setup({
      seat: 0,
      waitingFor: { type: "Priority", data: { player: 1 } },
      state: { active_player: 1, turn_decision_controller: 0 },
    });
    const { result } = renderHook(() => useTurnStatus());
    expect(result.current.isMyTurn).toBe(false); // not my turn (raw seat)
    expect(result.current.canIActNow).toBe(true); // but I act for it
  });

  describe("shared-team priority", () => {
    it.each([
      { viewer: "passed representative", seat: 0, authorizedActor: 1, canAct: false },
      { viewer: "unpassed teammate", seat: 1, authorizedActor: 1, canAct: true },
      { viewer: "opposing seat", seat: 2, authorizedActor: 1, canAct: false },
      { viewer: "turn controller", seat: 2, authorizedActor: 2, canAct: true },
      { viewer: "controlled teammate", seat: 1, authorizedActor: 2, canAct: false },
      { viewer: "spectator", seat: 0, authorizedActor: 1, canAct: false, spectate: true },
    ])("uses the outstanding 2HG binding for the $viewer", ({ seat, authorizedActor, canAct, spectate }) => {
      const waitingFor: WaitingFor = { type: "Priority", data: { player: 0 } };
      const bindings: DecisionBinding[] = [{ semantic_owner: 1, authorized_actor: authorizedActor }];
      setup({ seat, waitingFor, spectate });
      useGameStore.setState({
        gameState: buildGameState({
          active_player: 0,
          priority_player: authorizedActor,
          turn_decision_controller: authorizedActor === 2 ? 2 : 0,
          players: buildPlayers([0, 1, 2, 3]),
          seat_order: [0, 1, 2, 3],
          format_config: buildFormatConfig({
            format: "TwoHeadedGiant", team_based: true, starting_life: 30, min_players: 4, max_players: 4,
          }),
          waiting_for: waitingFor,
          derived: { priority_decision_bindings: bindings },
        }),
      });

      const { result } = renderHook(() => useTurnStatus());
      expect(result.current.waitingSeatId).toBe(1);
      expect(result.current.canIActNow).toBe(canAct);
      expect(result.current.waitingOnOpponent).toBe(!canAct && !spectate);
      expect(result.current.isMyTurn).toBe(seat === 0 && !spectate);
    });

    it.each([
      { viewer: "passed representative", seat: 0, canAct: false },
      { viewer: "teammate the window rotated to", seat: 1, canAct: true },
    ])("names the holder after the window rotates, for the $viewer", ({ seat, canAct }) => {
      // CR 805.5b: the team keeps priority until it passes as a team; seat 0
      // passed and the engine rotates its prompt to teammate 1. Only the
      // holder is unpassed, so the engine omits the list, yet it still lets
      // seat 0 submit for the team (canSubmit).
      const waitingFor: WaitingFor = { type: "Priority", data: { player: 1 } };
      setup({ seat, waitingFor });
      useGameStore.setState({
        gameState: buildGameState({
          active_player: 0,
          priority_player: 1,
          players: buildPlayers([0, 1, 2, 3]),
          seat_order: [0, 1, 2, 3],
          format_config: buildFormatConfig({ format: "TwoHeadedGiant", team_based: true }),
          waiting_for: waitingFor,
          derived: {},
        }),
        viewerInteraction: { ...recommendedPassView("pass", seat), canSubmit: true },
      });

      const { result } = renderHook(() => useTurnStatus());
      expect(result.current.waitingSeatId).toBe(1);
      expect(result.current.canIActNow).toBe(canAct);
      expect(result.current.waitingOnOpponent).toBe(!canAct);
    });

    it("prefers the local authorized binding when both teammates still owe decisions", () => {
      const waitingFor: WaitingFor = { type: "Priority", data: { player: 0 } };
      setup({ seat: 1, waitingFor });
      useGameStore.setState({
        gameState: buildGameState({
          players: buildPlayers([0, 1, 2, 3]),
          seat_order: [0, 1, 2, 3],
          format_config: buildFormatConfig({ format: "TwoHeadedGiant", team_based: true }),
          waiting_for: waitingFor,
          derived: {
            priority_decision_bindings: [
              { semantic_owner: 0, authorized_actor: 0 },
              { semantic_owner: 1, authorized_actor: 1 },
            ],
          },
        }),
      });

      const { result } = renderHook(() => useTurnStatus());
      expect(result.current.waitingSeatId).toBe(1);
      expect(result.current.canIActNow).toBe(true);
    });
  });

  it("spectator: never frames a decision as the viewer's own", () => {
    setup({ seat: 0, waitingFor: { type: "Priority", data: { player: 0 } }, spectate: true });
    const { result } = renderHook(() => useTurnStatus());
    expect(result.current.isMyTurn).toBe(false);
    expect(result.current.canIActNow).toBe(false);
    expect(result.current.waitingOnOpponent).toBe(false);
    // The seat is still resolved so the status line can name it neutrally.
    expect(result.current.waitingSeatId).toBe(0);
  });

  it("game over: nothing pending to narrate", () => {
    setup({ seat: 0, waitingFor: { type: "GameOver", data: { winner: 0 } } });
    const { result } = renderHook(() => useTurnStatus());
    expect(result.current.waitingSeatId).toBeNull();
    expect(result.current.reason).toBeNull();
  });

  it.each([
    ["holds no answer", false],
    ["holds the answers", true],
  ])("narrates no seat for the consent prompt when the client %s", (_label, answers) => {
    setup({
      seat: 0,
      waitingFor: { type: "ResolveAllConsent", data: { epoch: 1, representative: 0 } },
    });
    useGameStore.setState({
      legalActions: answers
        ? [{ type: "RespondResolveAllConsent", data: { epoch: 1, decision: { type: "Grant" } } }]
        : [],
    });
    const { result } = renderHook(() => useTurnStatus());
    expect(result.current.canIActNow).toBe(answers);
    expect(result.current.waitingSeatId).toBeNull();
    expect(result.current.waitingOnOpponent).toBe(false);
  });

  it("resolves the semantic actor for delegated decisions (Assist helper, not caster)", () => {
    // CR 702.132a: the chosen helper acts, not the caster. waitingPlayer routes
    // this; useTurnStatus must surface the helper as the waiting seat.
    setup({
      seat: 0,
      waitingFor: { type: "AssistPayment", data: { caster: 1, chosen: 0, max_generic: 3 } },
      state: { active_player: 1 },
    });
    const { result } = renderHook(() => useTurnStatus());
    expect(result.current.waitingSeatId).toBe(0);
    expect(result.current.canIActNow).toBe(true);
  });
});
