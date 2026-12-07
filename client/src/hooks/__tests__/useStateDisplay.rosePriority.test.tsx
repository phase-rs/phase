import { act, cleanup, renderHook } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { WaitingFor } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import {
  OWN_PRIORITY_PAUSE_MS,
  PRIORITY_PAUSE_MS,
  type LightTone,
  type StateDisplay,
} from "../../viewmodel/stateDisplay.ts";
import { useStateDisplay } from "../useStateDisplay.ts";
import {
  priorityPauseRememberedWaits,
  priorityPauseTimerArmed,
  resetPriorityPauseClock,
} from "../useRosePriorityLight.ts";
import {
  buildGameState,
  buildPlayers,
  buildPriorityWaitingFor,
  buildStackEntry,
  waitingForFactory,
} from "../../test/factories/gameStateFactory.ts";

/** What the table wash renders: the light's tone once the shared pause has run. */
function shown(display: StateDisplay): LightTone | null {
  return display.priorityPauseLit && display.act !== "none" ? display.light.tone : null;
}

function setWait(
  waitingFor: WaitingFor,
  overrides: Parameters<typeof buildGameState>[0] = {},
): void {
  useGameStore.setState({
    gameMode: "local",
    gameState: buildGameState({
      turn_number: 4,
      active_player: 0,
      players: buildPlayers([0, 1, 2, 3]),
      waiting_for: waitingFor,
      ...overrides,
    }),
    waitingFor,
  });
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(0);
  resetPriorityPauseClock();
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
});

afterEach(() => {
  cleanup();
  resetPriorityPauseClock();
  vi.useRealTimers();
  useGameStore.setState({
    gameState: null,
    waitingFor: null,
    gameMode: null,
    gameSessionGeneration: 1,
  });
});

describe("the shared priority pause", () => {
  it("never lights for quick passes between seats", () => {
    const { result, rerender } = renderHook(() => useStateDisplay());

    for (const seat of [1, 2, 3, 1, 2]) {
      act(() => {
        setWait(buildPriorityWaitingFor({ data: { player: seat } }));
      });
      act(() => {
        vi.advanceTimersByTime(260);
      });
      rerender();
      expect(shown(result.current)).toBeNull();
    }
  });

  it("lights after the game waits on the same seat for 2000ms", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
    const { result } = renderHook(() => useStateDisplay());

    act(() => {
      vi.advanceTimersByTime(PRIORITY_PAUSE_MS - 1);
    });
    expect(shown(result.current)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(shown(result.current)).toBe("rose");
  });

  it("restarts when the game starts waiting on another seat", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
    const { result, rerender } = renderHook(() => useStateDisplay());

    act(() => {
      vi.advanceTimersByTime(1_500);
    });
    expect(shown(result.current)).toBeNull();

    act(() => {
      setWait(buildPriorityWaitingFor({ data: { player: 2 } }));
    });
    act(() => {
      vi.advanceTimersByTime(1_500);
    });
    rerender();
    expect(shown(result.current)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(500);
    });
    expect(shown(result.current)).toBe("rose");
  });

  it("never lights across a chain of automatic passes and step boundaries", () => {
    const { result } = renderHook(() => useStateDisplay());

    for (const seat of [1, 2, 3, 1, 2, 3]) {
      act(() => {
        setWait(buildPriorityWaitingFor({ data: { player: seat } }));
      });
      act(() => {
        vi.advanceTimersByTime(400);
      });
      expect(shown(result.current)).toBeNull();

      // The phase passes through automatically: nothing is waited on.
      act(() => {
        useGameStore.setState({ waitingFor: null });
      });
      act(() => {
        vi.advanceTimersByTime(100);
      });
    }
  });

  it("restarts when a wait is interrupted between React renders", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
    const { result } = renderHook(() => useStateDisplay());

    act(() => {
      vi.advanceTimersByTime(1_500);
    });

    // One batch: priority moves to seat 2 and back to seat 1 before React
    // renders the intermediate window. The store observer still sees it.
    act(() => {
      setWait(buildPriorityWaitingFor({ data: { player: 2 } }));
      setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
    });

    act(() => {
      vi.advanceTimersByTime(PRIORITY_PAUSE_MS - 1);
    });
    expect(shown(result.current)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(shown(result.current)).toBe("rose");
  });

  it("keeps your short pause when priority leaves and returns between renders", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 0 } }));
    const { result } = renderHook(() => useStateDisplay());
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS);
    });
    expect(shown(result.current)).toBe("emerald");

    act(() => {
      setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
      setWait(buildPriorityWaitingFor({ data: { player: 0 } }));
    });
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS - 1);
    });
    expect(shown(result.current)).toBeNull();
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(shown(result.current)).toBe("emerald");
  });

  it("keeps the pause through arming and cancelling auto-pass", () => {
    const priority = buildPriorityWaitingFor({ data: { player: 1 } });
    setWait(priority);
    const { result } = renderHook(() => useStateDisplay());

    act(() => {
      vi.advanceTimersByTime(1_500);
    });
    // The same seat still holds the same priority window; only the local
    // presentation turns amber.
    act(() => {
      setWait(priority, {
        auto_pass: { 0: { type: "UntilTurnBoundary", until: "MyNextTurnStart" } },
      });
    });
    expect(shown(result.current)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(100);
    });
    act(() => {
      setWait(priority);
    });

    // The original wait began at 0 and has run for 1600 ms: 400 remaining.
    act(() => {
      vi.advanceTimersByTime(PRIORITY_PAUSE_MS - 1_601);
    });
    expect(shown(result.current)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(shown(result.current)).toBe("rose");
  });

  it("catches up when a hidden tab's timer is late", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
    const { result } = renderHook(() => useStateDisplay());

    // Time passes with no timer callback, as in a background tab.
    act(() => {
      vi.setSystemTime(PRIORITY_PAUSE_MS + 500);
    });
    expect(shown(result.current)).toBeNull();

    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(shown(result.current)).toBe("rose");
  });

  it("does not restart on a state update that keeps the same seat on priority", () => {
    const priority = buildPriorityWaitingFor({ data: { player: 1 } });
    setWait(priority);
    const { result } = renderHook(() => useStateDisplay());

    act(() => {
      vi.advanceTimersByTime(1_500);
    });
    // A fresh engine snapshot with the same window: same seat, same kind.
    act(() => {
      setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
    });
    act(() => {
      vi.advanceTimersByTime(500);
    });
    expect(shown(result.current)).toBe("rose");
  });

  it("lights a real decision immediately", () => {
    setWait(waitingForFactory.targetSelection({ player: 1 }).build());
    const { result } = renderHook(() => useStateDisplay());

    expect(shown(result.current)).toBe("rose");
    act(() => {
      vi.advanceTimersByTime(0);
    });
    expect(shown(result.current)).toBe("rose");
  });

  it("keeps the local seat's own priority emerald behind the short pause", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 0 } }));
    const mine = renderHook(() => useStateDisplay());
    expect(shown(mine.result.current)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS - 1);
    });
    expect(shown(mine.result.current)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(shown(mine.result.current)).toBe("emerald");
  });

  it("never flashes emerald through a short own-seat pass", () => {
    const { result } = renderHook(() => useStateDisplay());

    act(() => {
      setWait(buildPriorityWaitingFor({ data: { player: 0 } }));
    });
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS - 100);
    });
    expect(shown(result.current)).toBeNull();

    // The automatic pass moves on before the short pause elapses.
    act(() => {
      setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
    });
    act(() => {
      vi.advanceTimersByTime(300);
    });
    expect(shown(result.current)).toBeNull();
  });

  it("keeps a shared real decision's amber immediate", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 0 } }));
    const mine = renderHook(() => useStateDisplay());

    const shared: WaitingFor = {
      type: "MulliganDecision",
      data: {
        pending: [
          { player: 1, mulligan_count: 0, phase: { type: "Declare" } },
          { player: 2, mulligan_count: 0, phase: { type: "Declare" } },
        ],
        free_first_mulligan: false,
      },
    };
    act(() => {
      setWait(shared);
    });
    expect(shown(mine.result.current)).toBe("amber");
    expect(shown(mine.result.current)).toBe("amber");
  });

  it("keeps an auto-pass's amber behind the long pause, and its stop control immediate", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 1 } }), {
      auto_pass: { 0: { type: "UntilTurnBoundary", until: "MyNextTurnStart" } },
    });
    const { result } = renderHook(() => useStateDisplay());

    expect(result.current.autoPass).toBe("myNextTurn");
    expect(shown(result.current)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(PRIORITY_PAUSE_MS - 1);
    });
    expect(shown(result.current)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(shown(result.current)).toBe("amber");
  });

  it("uses one clock when rose turns amber mid-window instead of restarting", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
    const { result } = renderHook(() => useStateDisplay());

    act(() => {
      vi.advanceTimersByTime(1_200);
    });
    // Arming the auto-pass recolours the bottom plate; the wait is the same.
    act(() => {
      setWait(buildPriorityWaitingFor({ data: { player: 1 } }), {
        auto_pass: { 0: { type: "UntilTurnBoundary", until: "MyNextTurnStart" } },
      });
    });
    expect(shown(result.current)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(PRIORITY_PAUSE_MS - 1_201);
    });
    expect(shown(result.current)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(shown(result.current)).toBe("amber");
  });

  it("gives a shared ordinary priority window 800ms only to its bottom actor", () => {
    const sharedGameState = (perspective: number) => buildGameState({
      turn_number: 4,
      active_player: perspective,
      players: buildPlayers([0, 1, 2, 3]),
      waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }),
      derived: {
        priority_decision_bindings: [
          { semantic_owner: 0, authorized_actor: 0 },
          { semantic_owner: 1, authorized_actor: 1 },
        ],
      },
    });

    useGameStore.setState({
      gameMode: "local",
      gameState: sharedGameState(0),
      waitingFor: buildPriorityWaitingFor({ data: { player: 0 } }),
    });
    const actor = renderHook(() => useStateDisplay());
    expect(shown(actor.result.current)).toBeNull();
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS);
    });
    expect(shown(actor.result.current)).toBe("amber");
    actor.unmount();

    resetPriorityPauseClock();
    useMultiplayerStore.setState({ activePlayerId: 2, isSpectator: false });
    useGameStore.setState({
      gameMode: "online",
      gameState: sharedGameState(2),
      waitingFor: buildPriorityWaitingFor({ data: { player: 0 } }),
    });
    const bystander = renderHook(() => useStateDisplay());
    expect(shown(bystander.result.current)).toBeNull();
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS);
    });
    expect(shown(bystander.result.current)).toBeNull();
    act(() => {
      vi.advanceTimersByTime(PRIORITY_PAUSE_MS - OWN_PRIORITY_PAUSE_MS);
    });
    expect(shown(bystander.result.current)).toBe("amber");
    bystander.unmount();
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
  });

  it("keeps one pause through StrictMode's setup-cleanup-setup", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
    const { result } = renderHook(() => useStateDisplay(), { wrapper: StrictMode });

    act(() => {
      vi.advanceTimersByTime(PRIORITY_PAUSE_MS - 1);
    });
    expect(shown(result.current)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(shown(result.current)).toBe("rose");
  });

  it("gives a late mount the same pause the earlier surfaces read", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
    const early = renderHook(() => useStateDisplay());

    act(() => {
      vi.advanceTimersByTime(1_200);
    });
    // A tab switch or layout change mounts a second reader 1200 ms in.
    const late = renderHook(() => useStateDisplay());
    expect(shown(late.result.current)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(800);
    });
    expect(shown(early.result.current)).toBe("rose");
    expect(shown(late.result.current)).toBe("rose");
  });

  it("drops the timer when the last surface leaves the game", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
    const first = renderHook(() => useStateDisplay());
    act(() => {
      vi.advanceTimersByTime(1_500);
    });
    expect(priorityPauseTimerArmed()).toBe(true);

    first.unmount();
    expect(priorityPauseTimerArmed()).toBe(false);
  });

  it("never carries a pause across a replaced game", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
    const { result } = renderHook(() => useStateDisplay());
    act(() => {
      vi.advanceTimersByTime(1_500);
    });

    act(() => {
      useGameStore.setState({ gameSessionGeneration: 99 });
    });
    expect(shown(result.current)).toBeNull();

    act(() => {
      vi.advanceTimersByTime(PRIORITY_PAUSE_MS);
    });
    expect(shown(result.current)).toBe("rose");
  });

  it("starts a new pause when the same seat holds priority again next turn", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 1 } }), { turn_number: 4 });
    const { result } = renderHook(() => useStateDisplay());
    act(() => {
      vi.advanceTimersByTime(1_500);
    });
    expect(shown(result.current)).toBeNull();

    // The turn ends with nothing waited on, then the same seat gets priority.
    act(() => {
      useGameStore.setState({ waitingFor: null });
    });
    act(() => {
      vi.advanceTimersByTime(300);
    });
    act(() => {
      setWait(buildPriorityWaitingFor({ data: { player: 1 } }), { turn_number: 5 });
    });
    // 1500 + 300 + 1500 = 3300 ms in all: a pause carried over from last turn
    // would already be lit, a fresh one has 500 ms to go.
    act(() => {
      vi.advanceTimersByTime(1_500);
    });
    expect(shown(result.current)).toBeNull();
    act(() => {
      vi.advanceTimersByTime(500);
    });
    expect(shown(result.current)).toBe("rose");
  });

  it("restarts the pause for a different window of the same seat with no null state between", () => {
    // Seat 0 (the bottom seat, 800 ms) holds the upkeep window, then the engine
    // publishes the draw-step window for the same seat in the next snapshot.
    setWait(buildPriorityWaitingFor({ data: { player: 0 } }), { phase: "Upkeep" });
    const { result } = renderHook(() => useStateDisplay());
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS);
    });
    expect(result.current.priorityPauseLit).toBe(true);

    act(() => {
      setWait(buildPriorityWaitingFor({ data: { player: 0 } }), { phase: "Draw" });
    });
    expect(result.current.priorityPauseLit).toBe(false);
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS - 1);
    });
    expect(result.current.priorityPauseLit).toBe(false);
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(result.current.priorityPauseLit).toBe(true);
  });

  it("restarts the pause when a land is played and priority returns on an empty stack", () => {
    // CR 117.3c: in this empty-stack fixture the land play triggers nothing, so
    // turn, step, seat and stack stay as they were and the engine's land count
    // is the only published change.
    setWait(buildPriorityWaitingFor({ data: { player: 0 } }), {
      phase: "PreCombatMain",
      lands_played_this_turn: 0,
    });
    const { result } = renderHook(() => useStateDisplay());
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS);
    });
    expect(result.current.priorityPauseLit).toBe(true);

    act(() => {
      setWait(buildPriorityWaitingFor({ data: { player: 0 } }), {
        phase: "PreCombatMain",
        lands_played_this_turn: 1,
      });
    });
    expect(result.current.priorityPauseLit).toBe(false);
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS - 1);
    });
    expect(result.current.priorityPauseLit).toBe(false);
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(result.current.priorityPauseLit).toBe(true);
  });

  // The engine publishes one window identity for every viewer of the same state
  // (pinned in crates/engine/tests/integration/priority_window_identity.rs:
  // identical_for_every_viewer_and_equals_the_authoritative_counter and the
  // filtered-transport test, which read each seat's and a spectator's own
  // projection). Here the client's key is shown to follow that value whatever
  // role the local client has; the role changes only the pause length.
  it.each([
    { viewer: "the acting seat", seat: 0, spectator: false },
    { viewer: "an opponent", seat: 1, spectator: false },
    { viewer: "a third seat of four", seat: 2, spectator: false },
    { viewer: "a spectator", seat: 0, spectator: true },
  ])("keys the pause on the engine's window identity whatever the local role ($viewer): a new window restarts it, a display-only write keeps it", ({ seat, spectator }) => {
    // CR 702.143b + CR 117.3c: Foretell uses no stack and returns priority to the
    // same player, so no published state field changes but the window identity.
    useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: spectator });
    const wait = buildPriorityWaitingFor({ data: { player: 0 } });
    const at = (identity: number, extra: Parameters<typeof buildGameState>[0] = {}) =>
      setWait(wait, { phase: "PreCombatMain", derived: { priority_window_identity: identity }, ...extra });
    at(1);
    const { result } = renderHook(() => useStateDisplay());
    act(() => {
      vi.advanceTimersByTime(PRIORITY_PAUSE_MS);
    });
    expect(result.current.priorityPauseLit).toBe(true);

    // A hand reorder (CR 402.3) or a preference write: a new snapshot, the same window.
    act(() => at(1, { priority_passing_modes: { 0: "FullControl" } }));
    expect(result.current.priorityPauseLit).toBe(true);

    // The special action: every state field the same, the engine's window new.
    act(() => at(2, { priority_passing_modes: { 0: "FullControl" } }));
    expect(result.current.priorityPauseLit).toBe(false);
    act(() => {
      vi.advanceTimersByTime(PRIORITY_PAUSE_MS);
    });
    expect(result.current.priorityPauseLit).toBe(true);
  });

  it("restarts the pause after an undo to a checkpoint, whose window count restarts at 0", () => {
    // An undo keeps the session generation and bumps the rewind count
    // (dispatch.ts undoLastAction); the restored state's runtime-only count is 0
    // again, so the same state fields and identity must still be a new wait.
    const wait = buildPriorityWaitingFor({ data: { player: 0 } });
    const at = (identity: number) =>
      setWait(wait, { phase: "PreCombatMain", derived: { priority_window_identity: identity } });
    useGameStore.setState({ rewindCount: 0 });
    at(0);
    const { result } = renderHook(() => useStateDisplay());
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS);
    });
    expect(result.current.priorityPauseLit).toBe(true);
    act(() => {
      useGameStore.setState({ rewindCount: 1 });
      at(0);
    });
    expect(result.current.priorityPauseLit).toBe(false);
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS);
    });
    expect(result.current.priorityPauseLit).toBe(true);
    useGameStore.setState({ rewindCount: 0 });
  });

  it("follows the engine's window identity alone: board changes inside one identity keep the pause", () => {
    // With the identity present (0 included) the client does not rebuild the
    // window from the board: a land count, a stack entry or a step change that the
    // engine reports inside the same window keeps the elapsed pause.
    const wait = buildPriorityWaitingFor({ data: { player: 0 } });
    setWait(wait, { phase: "PreCombatMain", lands_played_this_turn: 0, derived: { priority_window_identity: 0 } });
    const { result } = renderHook(() => useStateDisplay());
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS);
    });
    expect(result.current.priorityPauseLit).toBe(true);
    act(() => setWait(wait, {
      phase: "PostCombatMain",
      lands_played_this_turn: 1,
      steps_started_this_turn: { PostCombatMain: 2 },
      stack: [buildStackEntry({ id: 90 })],
      derived: { priority_window_identity: 0 },
    }));
    expect(result.current.priorityPauseLit).toBe(true);
    // A new engine identity is a new window even with every board input unchanged.
    act(() => setWait(wait, {
      phase: "PostCombatMain",
      lands_played_this_turn: 1,
      steps_started_this_turn: { PostCombatMain: 2 },
      stack: [buildStackEntry({ id: 90 })],
      derived: { priority_window_identity: 1 },
    }));
    expect(result.current.priorityPauseLit).toBe(false);
  });

  it("falls back to the state-field key when the engine publishes no window identity", () => {
    // An older server omits the field; the engine publishes it at ordinary Priority
    // with or without an interaction session.
    const wait = buildPriorityWaitingFor({ data: { player: 0 } });
    setWait(wait, { phase: "PreCombatMain" });
    const { result } = renderHook(() => useStateDisplay());
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS);
    });
    expect(result.current.priorityPauseLit).toBe(true);
    act(() => setWait(wait, { phase: "PreCombatMain", priority_passing_modes: { 0: "FullControl" } }));
    expect(result.current.priorityPauseLit).toBe(true);
    // The fallback still separates windows by its own fields (a land play).
    act(() => setWait(wait, { phase: "PreCombatMain", lands_played_this_turn: 1 }));
    expect(result.current.priorityPauseLit).toBe(false);
  });

  it("keeps the elapsed pause through a preference-only update after a land", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 0 } }), {
      phase: "PreCombatMain",
      lands_played_this_turn: 1,
    });
    const { result } = renderHook(() => useStateDisplay());
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS);
    });
    expect(result.current.priorityPauseLit).toBe(true);

    act(() => {
      setWait(buildPriorityWaitingFor({ data: { player: 0 } }), {
        phase: "PreCombatMain",
        lands_played_this_turn: 1,
        priority_passing_modes: { 0: "FullControl" },
      });
    });
    expect(result.current.priorityPauseLit).toBe(true);
  });

  it("keeps the elapsed pause through updates inside one window", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 0 } }), { phase: "Upkeep" });
    const { result } = renderHook(() => useStateDisplay());
    act(() => {
      vi.advanceTimersByTime(OWN_PRIORITY_PAUSE_MS);
    });
    expect(result.current.priorityPauseLit).toBe(true);

    // A life change and a new snapshot object: the same window.
    act(() => {
      setWait(buildPriorityWaitingFor({ data: { player: 0 } }), {
        phase: "Upkeep",
        players: buildPlayers([0, 1, 2, 3]).map((player) => ({ ...player, life: 17 })),
      });
    });
    expect(result.current.priorityPauseLit).toBe(true);
  });

  it("forgets the old session's remembered waits when a game is replaced", () => {
    useGameStore.setState({ gameSessionGeneration: 1 });
    setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
    renderHook(() => useStateDisplay());
    act(() => {
      setWait(buildPriorityWaitingFor({ data: { player: 2 } }));
    });
    expect(priorityPauseRememberedWaits()).toBe(2);

    act(() => {
      useGameStore.setState({ gameSessionGeneration: 7 });
    });
    expect(priorityPauseRememberedWaits()).toBe(1);
  });

  it("keeps a spectator's rose priority behind the same pause", () => {
    setWait(buildPriorityWaitingFor({ data: { player: 1 } }));
    useGameStore.setState({ gameMode: "spectate" });
    const { result } = renderHook(() => useStateDisplay());

    expect(shown(result.current)).toBeNull();
    act(() => {
      vi.advanceTimersByTime(PRIORITY_PAUSE_MS);
    });
    expect(shown(result.current)).toBe("rose");
  });
});
