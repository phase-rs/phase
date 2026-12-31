import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState, Phase } from "../../../adapter/types";
import { dispatchAction } from "../../../game/dispatch.ts";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import {
  buildGameState,
  buildPassOffer,
  buildPlayers,
  buildPriorityWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { ActionButton } from "../ActionButton";
import { forgetPassPresses } from "../../../game/passPressState.ts";

// Each test starts with no press behind it.
afterEach(forgetPassPresses);

vi.mock("../../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(),
  dispatchResolveAll: vi.fn(),
}));

/** `seats` seats; the local seat 0 holds priority on an empty stack with the given engine-published `derived`. */
function emptyStackWindow(derived: Record<string, unknown>, seats = 3, activePlayer = 0) {
  const ids = Array.from({ length: seats }, (_, id) => id);
  const state = buildGameState({
    players: buildPlayers(ids),
    seat_order: ids,
    active_player: activePlayer,
    priority_player: 0,
    phase: "PreCombatMain",
    turn_decision_controller: activePlayer,
    waiting_for: buildPriorityWaitingFor({ data: { player: 0 } }),
    auto_pass: {},
    stack: [],
    derived,
  } as Partial<GameState>);
  useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, actionPending: false });
  useGameStore.setState({
    gameMode: "online",
    gameState: state,
    waitingFor: state.waiting_for,
    legalActions: [],
    viewerInteraction: null,
  });
}

beforeEach(() => {
  vi.mocked(dispatchAction).mockClear();
});

afterEach(() => {
  cleanup();
  useGameStore.setState({ viewerInteraction: null });
});

describe("the empty-stack pass buttons say what the pass does", () => {
  it.each([
    ["Untap", "Go to Untap"],
    ["Upkeep", "Go to Upkeep"],
    ["Draw", "Go to Draw"],
    ["PreCombatMain", "Go to Main Phase 1"],
    ["BeginCombat", "Go to Combat"],
    ["DeclareAttackers", "Go to Attackers"],
    ["DeclareBlockers", "Go to Blockers"],
    ["CombatDamage", "Go to Damage"],
    ["EndCombat", "Go to End of Combat"],
    ["PostCombatMain", "Go to Main Phase 2"],
    ["End", "Go to End Step"],
    ["Cleanup", "Go to Cleanup"],
  ] as const satisfies ReadonlyArray<readonly [Phase, string]>)(
    "names the %s step as %s",
    (phase, label) => {
      emptyStackWindow({ ...buildPassOffer({ type: "Step", data: phase }) });
      render(<ActionButton />);

      const main = screen.getByRole("button", { name: label });
      expect(main).toBeEnabled();
      fireEvent.click(main);
      expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });
    },
  );

  it("reads Go to Next Turn when the engine's pass ends the turn", () => {
    emptyStackWindow({ ...buildPassOffer({ type: "NextTurn" }) });
    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Go to Next Turn" })).toBeEnabled();
  });

  it.each([
    ["an Unknown destination", { ...buildPassOffer({ type: "Unknown" }) }],
    ["no destination from an older writer", {}],
  ])("keeps Pass Priority for %s", (_name, derived) => {
    emptyStackWindow(derived);
    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Pass Priority" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "End turn" })).toBeEnabled();
  });

  it.each([2, 3, 4])("says Pass Priority with %i seats, and sends the end-of-turn auto-pass on an opponent's turn", (seats) => {
    emptyStackWindow({ ...buildPassOffer({ type: "Step", data: "DeclareAttackers" }), turn: { owner: { type: "Individual", data: 1 } } }, seats, 1);
    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Pass Priority" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Pass All" }));
    expect(dispatchAction).toHaveBeenCalledWith({
      type: "SetAutoPass",
      data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
    });
  });

  it.each(["ShortenedShortcut", "NoDecision"] as const)("disables both pass buttons while %s withholds the pass, and sends nothing", (reason) => {
    emptyStackWindow({ pass_destination: null, pass_submission: null, auto_pass_refusal: reason });
    render(<ActionButton />);

    const main = screen.getByRole("button", { name: "Pass Priority" });
    const secondary = screen.getByRole("button", { name: "End turn" });
    expect(main).toBeDisabled();
    expect(secondary).toBeDisabled();
    fireEvent.click(main);
    fireEvent.click(secondary);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it.each(["ShortenedShortcut", "NoDecision"] as const)("disables only Pass turn when %s is published beside a pass destination", (reason) => {
    emptyStackWindow({ ...buildPassOffer({ type: "Step", data: "BeginCombat" }), auto_pass_refusal: reason });
    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Go to Combat" })).toBeEnabled();
    const secondary = screen.getByRole("button", { name: "End turn" });
    expect(secondary).toBeDisabled();
    fireEvent.click(secondary);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  // Archenemy seat 0 is the archenemy, so the passed hero views from seat 1.
  it.each([
    ["TwoHeadedGiant", 0, 1],
    ["Archenemy", 1, 2],
  ] as const)("keeps Pass turn for a %s teammate who already passed, as the engine accepts it", (format, viewer, holder) => {
    emptyStackWindow({ pass_destination: null, pass_submission: null }, 4, viewer);
    useMultiplayerStore.setState({ activePlayerId: viewer });
    const waiting = buildPriorityWaitingFor({ data: { player: holder } });
    const state = useGameStore.getState().gameState!;
    useGameStore.setState({
      gameState: {
        ...state,
        format_config: { ...state.format_config!, format },
        turn_decision_controller: undefined,
        waiting_for: waiting,
        priority_player: holder,
      },
      waitingFor: waiting,
      viewerInteraction: { canSubmit: true, authorizedSubmitters: [viewer], opportunities: [] } as never,
    });
    render(<ActionButton />);

    expect(screen.getByRole("button", { name: "Pass Priority" })).toBeDisabled();
    const secondary = screen.getByRole("button", { name: "End turn" });
    expect(secondary).toBeEnabled();
    fireEvent.click(secondary);
    expect(dispatchAction).toHaveBeenCalledExactlyOnceWith({
      type: "SetAutoPass",
      data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
    });
  });

  it.each([
    ["a spectator", { isSpectator: true }],
    ["a seat that does not hold priority", { activePlayerId: 1 }],
  ])("shows disabled Pass turn and Waiting without an actionable destination for %s", (_name, viewer) => {
    emptyStackWindow({ ...buildPassOffer({ type: "Step", data: "BeginCombat" }) });
    useMultiplayerStore.setState(viewer);
    render(<ActionButton />);

    // Only TurnStatusLine narrates who the table is waiting on.
    const buttons = screen.getAllByRole("button");
    expect(buttons.map((b) => (b.textContent ?? "").trim())).toEqual(["Waiting", "End turn"]);
    expect(screen.queryByRole("button", { name: /^Go to Combat$/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    // Waiting is switched off by attribute: `disabled` would drop the focus of the button that was pressed.
    for (const button of buttons) {
      expect(button.matches(':disabled, [aria-disabled="true"]')).toBe(true);
      fireEvent.click(button);
    }
    expect(dispatchAction).not.toHaveBeenCalled();
  });
});
