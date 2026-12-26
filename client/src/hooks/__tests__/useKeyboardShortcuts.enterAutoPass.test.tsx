import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import {
  buildGameState,
  buildPassOffer,
  buildPlayers,
  buildPriorityWaitingFor,
} from "../../test/factories/gameStateFactory";
import { useKeyboardShortcuts } from "../useKeyboardShortcuts";
import { forgetPassPresses } from "../../game/passPressState";

// Each test starts with no press behind it.
afterEach(forgetPassPresses);

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());

vi.mock("../../game/dispatch", () => ({
  dispatchAction: dispatchActionMock,
}));

function KeyboardHarness() {
  useKeyboardShortcuts();
  return null;
}

/** Seat `seat` (not necessarily 0) holds priority in a `seats`-seat game with the given `derived` and `auto_pass`. */
function seed(
  derived: Record<string, unknown>,
  autoPass: Record<string, unknown> = {},
  seat = 2,
  seats = 3,
  waitingForType: "Priority" | "DeclareAttackers" | "DeclareBlockers" = "Priority",
) {
  const ids = Array.from({ length: seats }, (_, id) => id);
  const waitingFor = waitingForType === "Priority"
    ? buildPriorityWaitingFor({ data: { player: seat } })
    : waitingForType === "DeclareAttackers"
      ? { type: "DeclareAttackers" as const, data: { player: seat, valid_attacker_ids: [] } }
      : { type: "DeclareBlockers" as const, data: { player: seat, valid_blocker_ids: [], valid_block_targets: {} } };
  const gameState = buildGameState({
    players: buildPlayers(ids),
    seat_order: ids,
    active_player: seat,
    priority_player: seat,
    turn_decision_controller: seat,
    waiting_for: waitingFor as never,
    auto_pass: autoPass,
    stack: [],
    derived,
  } as never);
  act(() => {
    useGameStore.setState({ gameMode: "online", gameState, waitingFor: waitingFor as never, stateHistory: [] });
    useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: false });
  });
}

function pressEnter(): void {
  act(() => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", cancelable: true }));
  });
}

function pressSpace(): void {
  act(() => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key: " ", cancelable: true }));
  });
}

function pressEscape(): void {
  act(() => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", cancelable: true }));
  });
}

const ARM: GameAction = {
  type: "SetAutoPass",
  data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
};

describe("Enter arms and cancels the end-of-turn auto-pass; Space honours the withheld pass", () => {
  beforeEach(() => {
    dispatchActionMock.mockReset();
    dispatchActionMock.mockResolvedValue(undefined);
  });
  afterEach(() => {
    cleanup();
    act(() => useGameStore.getState().reset());
  });

  // A shared-team teammate who already passed has a null destination, yet the engine stores their standing auto-pass
  // (engine.rs install_auto_pass_and_pass_priority), so Enter must still arm it; only the Pass buttons and Space read the
  // withheld answer.
  it("still arms while the engine withholds the pass (a passed teammate's standing preference is accepted)", () => {
    seed({ pass_destination: null, pass_submission: null });
    render(<KeyboardHarness />);
    pressEnter();
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith(ARM);
  });

  it("per seat: another seat's armed auto-pass neither cancels the local seat's Enter nor triggers its Escape", () => {
    seed({ ...buildPassOffer({ type: "Step", data: "BeginCombat" }) }, { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } });
    render(<KeyboardHarness />);
    pressEnter();
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith(ARM);
    dispatchActionMock.mockClear();
    pressEscape();
    expect(dispatchActionMock).not.toHaveBeenCalled();
  });

  it("still arms when the engine offers the pass, from a non-zero seat in a 3-seat game", () => {
    seed({ ...buildPassOffer({ type: "Step", data: "BeginCombat" }) });
    render(<KeyboardHarness />);
    pressEnter();
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith(ARM);
  });

  it("still arms when an older writer publishes no destination", () => {
    seed({});
    render(<KeyboardHarness />);
    pressEnter();
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith(ARM);
  });

  it("still cancels an existing auto-pass, even while the pass is withheld", () => {
    seed(
      { pass_destination: null, pass_submission: null },
      { 2: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
    );
    render(<KeyboardHarness />);
    pressEnter();
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith({ type: "CancelAutoPass" });
  });

  // The engine publishes pass_destination null for every non-Priority waiting state; that is not a withheld pass, and it
  // accepts SetAutoPass while attackers or blockers are being declared, so Enter keeps arming there.
  it.each(["DeclareAttackers", "DeclareBlockers"] as const)("still arms during %s, where pass_destination is null but nothing is withheld", (type) => {
    seed({ pass_destination: null, pass_submission: null }, {}, 2, 3, type);
    render(<KeyboardHarness />);
    pressEnter();
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith(ARM);
  });

  it("Space passes priority when the pass is offered, and sends nothing while the engine withholds it", () => {
    seed({ ...buildPassOffer({ type: "Step", data: "BeginCombat" }) });
    render(<KeyboardHarness />);
    pressSpace();
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith({ type: "PassPriority" });

    dispatchActionMock.mockClear();
    seed({ pass_destination: null, pass_submission: null });
    // Still claimed, so a focused button is not activated instead.
    const event = new KeyboardEvent("keydown", { key: " ", cancelable: true });
    act(() => {
      window.dispatchEvent(event);
    });
    expect(event.defaultPrevented).toBe(true);
    expect(dispatchActionMock).not.toHaveBeenCalled();
  });

  // Both refusals are published with the manual pass withheld (the shortened shortcut's holder, and the server's
  // intermediate frame). A controller can also be refused beside a destination published for another seat.
  it.each([
    ["ShortenedShortcut", "withheld", { pass_destination: null, pass_submission: null }],
    ["NoDecision", "withheld", { pass_destination: null, pass_submission: null }],
    ["ShortenedShortcut", "offered", buildPassOffer({ type: "Step", data: "BeginCombat" })],
  ] as const)("does not arm while %s is published with the pass %s, and still cancels an armed one", (reason, _pass, passFields) => {
    const refused = { ...passFields, auto_pass_refusal: reason };
    seed(refused);
    render(<KeyboardHarness />);
    pressEnter();
    expect(dispatchActionMock).not.toHaveBeenCalled();

    seed(refused, { 2: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } });
    pressEnter();
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith({ type: "CancelAutoPass" });
  });

  it.each([
    ["Enter", pressEnter],
    ["Escape", pressEscape],
  ] as const)("consumes a reported Stop refusal from %s", (_key, press) => {
    seed({}, { 2: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } });
    render(<KeyboardHarness />);
    const rejected = Promise.reject<void>(new Error("Stop refused"));
    // Keep the failure local to this test when the shortcut forgets to catch it.
    void rejected.catch(() => undefined);
    const catchRefusal = vi.spyOn(rejected, "catch");
    dispatchActionMock.mockReturnValueOnce(rejected);
    press();
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith({ type: "CancelAutoPass" });
    expect(catchRefusal).toHaveBeenCalled();
  });

  it("Escape cancels an armed auto-pass while the pass is withheld, and sends nothing when none is armed", () => {
    seed(
      { pass_destination: null, pass_submission: null },
      { 2: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
    );
    render(<KeyboardHarness />);
    pressEscape();
    expect(dispatchActionMock).toHaveBeenCalledExactlyOnceWith({ type: "CancelAutoPass" });

    dispatchActionMock.mockClear();
    seed({ pass_destination: null, pass_submission: null });
    pressEscape();
    expect(dispatchActionMock).not.toHaveBeenCalled();
  });
});
