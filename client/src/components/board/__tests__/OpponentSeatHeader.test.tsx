import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { TargetRef, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import {
  buildFormatConfig,
  buildGameState,
  buildPendingCast,
  buildPlayers,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  buildTargetSelectionWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { OpponentSeatHeader } from "../OpponentSeatHeader.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...(await importOriginal<Record<string, unknown>>()),
  dispatchAction: dispatchActionMock,
}));

function targetSelectionWaitingFor(legalPlayers: number[]): WaitingFor {
  const targets: TargetRef[] = legalPlayers.map((player) => ({ Player: player }));
  return buildTargetSelectionWaitingFor({
    data: {
      player: 0,
      selection: buildTargetSelectionProgress({ current_legal_targets: targets }),
      target_slots: [buildTargetSelectionSlot({ legal_targets: targets })],
      pending_cast: buildPendingCast(),
    },
  });
}

function createGameState(waitingFor: WaitingFor) {
  return buildGameState({
    players: buildPlayers([
      { id: 0, life: 40 },
      { id: 1, life: 40 },
      { id: 2, life: 40 },
      { id: 3, life: 40 },
    ]),
    waiting_for: waitingFor,
    seat_order: [0, 1, 2, 3],
    eliminated_players: [],
  });
}

// A Horde game: seat 1 is the Horde (engine flag `has_no_life_total`), and the
// format config carries the challenge deck the rules badge looks up.
function createHordeGameState(waitingFor: WaitingFor) {
  return buildGameState({
    players: buildPlayers([
      { id: 0, life: 100 },
      { id: 1, life: 0, has_no_life_total: true },
    ]),
    format_config: buildFormatConfig({
      format: "Horde",
      horde_ruleset: {
        challenge_deck: "CybermanHorde",
        wave: { type: "UntilNonToken", data: { count: { type: "Fixed", data: 1 } } },
        survivor_setup_turns: 3,
        combined_base_life: 100,
        per_extra_survivor_life_delta: -15,
        horde_creatures_forced_attackers: true,
        horde_creatures_haste: true,
      },
    }),
    waiting_for: waitingFor,
    seat_order: [0, 1],
    eliminated_players: [],
  });
}

describe("OpponentSeatHeader", () => {
  beforeEach(() => {
    dispatchActionMock.mockClear();
    // `useCanActForWaitingState` short-circuits on EITHER `gameMode === "spectate"`
    // OR `isSpectator`, and the two live in different module-singleton stores that
    // persist across tests in this file. Both are reset here, not only in
    // `afterEach`, so one spectator row cannot make every later seated row inert.
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    useGameStore.setState({ gameMode: null });
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("targets the opponent when the whole legal target plate is clicked", () => {
    const waitingFor = targetSelectionWaitingFor([1]);
    useGameStore.setState({
      gameState: createGameState(waitingFor),
      waitingFor,
    });

    render(<OpponentSeatHeader playerId={1} />);

    fireEvent.click(screen.getByRole("button", { name: "Target Opp 2" }));

    expect(dispatchActionMock).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: { Player: 1 } },
    });
  });

  it("does not target when the opponent player is not legal", () => {
    const waitingFor = targetSelectionWaitingFor([2]);
    useGameStore.setState({
      gameState: createGameState(waitingFor),
      waitingFor,
    });

    render(<OpponentSeatHeader playerId={1} />);

    fireEvent.click(screen.getByTestId("opponent-seat-header-1"));

    expect(screen.queryByRole("button", { name: "Target Opp 2" })).not.toBeInTheDocument();
    expect(dispatchActionMock).not.toHaveBeenCalled();
  });

  it("surfaces player-attached Auras (curses) for parity with the legacy HUD", () => {
    const waitingFor = targetSelectionWaitingFor([]);
    useGameStore.setState({
      gameState: {
        ...createGameState(waitingFor),
        derived: {
          auras_attached_to_player: { "1": [101, 102] },
        },
      },
      waitingFor,
    });

    render(<OpponentSeatHeader playerId={1} />);

    expect(
      screen.getByRole("button", { name: "2 enchantments on this player" }),
    ).toBeInTheDocument();
  });

  it("renders Next Up badge with tooltip text", () => {
    const waitingFor = targetSelectionWaitingFor([]);
    useGameStore.setState({
      gameState: {
        ...createGameState(waitingFor),
        derived: {
          turn_order: [{ player: 1, slot_index: 1, turns_from_now: 1, turn_number: 2 }],
        },
      },
      waitingFor,
    });

    render(<OpponentSeatHeader playerId={1} />);

    expect(screen.getByTitle("This player's turn is next.")).toHaveTextContent("Next Up");
  });

  it("fills the name plate with the seat colour only on that seat's turn", () => {
    const waitingFor = targetSelectionWaitingFor([]);
    const state = createGameState(waitingFor);
    state.active_player = 1;
    state.derived = { ...state.derived, turn: { owner: { type: "Individual", data: 1 } } };
    useGameStore.setState({ gameState: state, waitingFor });

    const { container, rerender } = render(<OpponentSeatHeader playerId={1} />);
    const header = screen.getByTestId("opponent-seat-header-1");
    expect(header).toHaveAttribute("data-turn-active", "true");
    // The root and the name plate inside it both carry the mark; the plate's
    // text is forced light so a seat colour never hides the life total.
    const marked = container.querySelectorAll<HTMLElement>("[data-turn-active]");
    expect(marked).toHaveLength(2);
    expect(marked[1].style.color).not.toBe("");

    useGameStore.setState({
      gameState: { ...state, active_player: 0, derived: { ...state.derived, turn: { owner: { type: "Individual", data: 0 } } } },
      waitingFor,
    });
    rerender(<OpponentSeatHeader playerId={1} />);
    expect(screen.getByTestId("opponent-seat-header-1")).not.toHaveAttribute("data-turn-active");
    expect(container.querySelectorAll("[data-turn-active]")).toHaveLength(0);
  });

  it("shows the Horde rules badge on the Horde seat and lists the deck's engine rules", () => {
    const waitingFor = targetSelectionWaitingFor([]);
    useGameStore.setState({ gameState: createHordeGameState(waitingFor), waitingFor });

    render(<OpponentSeatHeader playerId={1} />);

    const badge = screen.getByRole("img", { name: "Horde deck rules" });
    expect(badge).toBeInTheDocument();

    // Hovering surfaces the engine-authored rules for the configured deck,
    // resolved through the challenge-deck registry (no client-side derivation).
    fireEvent.mouseEnter(badge);
    expect(screen.getByText("Cyberman Horde")).toBeInTheDocument();
    expect(
      screen.getByText("Reveals until the first nontoken card is cast"),
    ).toBeInTheDocument();
  });

  it("does not show the Horde rules badge on a normal (non-Horde) opponent seat", () => {
    const waitingFor = targetSelectionWaitingFor([]);
    useGameStore.setState({ gameState: createGameState(waitingFor), waitingFor });

    render(<OpponentSeatHeader playerId={1} />);

    expect(
      screen.queryByRole("img", { name: "Horde deck rules" }),
    ).not.toBeInTheDocument();
  });

  it("leaves the Horde clock hoverable outside a target prompt", () => {
    // The identity block is pointer-events-none, so without the clock's own
    // override the defeat tooltip is unreachable on hover.
    const waitingFor = targetSelectionWaitingFor([]);
    useGameStore.setState({ gameState: createHordeGameState(waitingFor), waitingFor });

    render(<OpponentSeatHeader playerId={1} />);

    const clock = screen.getByTestId("horde-clock-1");
    expect(clock.parentElement).toHaveClass("pointer-events-auto");
    expect(clock.getAttribute("title")).toContain("controls no creatures");
  });

  it("keeps the seat clickable while the clock stays inert during a legal target prompt", () => {
    const waitingFor = targetSelectionWaitingFor([1]);
    useGameStore.setState({
      gameState: createHordeGameState(waitingFor),
      waitingFor,
    });

    render(<OpponentSeatHeader playerId={1} />);

    // The clock must not intercept the click the full-area target button owns.
    expect(screen.getByTestId("horde-clock-1").parentElement).toHaveClass("pointer-events-none");
    fireEvent.click(screen.getByRole("button", { name: "Target Opp 2" }));
    expect(dispatchActionMock).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: { Player: 1 } },
    });
  });

  // V8 — the actor-gate fix on the split-board seat surface. The target
  // `<button>` renders only when `isValidPlayerTarget`, which is now
  // `useCanActForWaitingState() && getWaitingForPlayerChoiceIds(waitingFor).includes(playerId)`.
  // `dispatch.ts` silently refuses a spectator's action, so offering the control
  // at all is a false live-looking affordance. The two seated targeting tests
  // above are this row's reach guards.
  it("offers no target control to a spectating client", () => {
    const waitingFor = targetSelectionWaitingFor([1]);
    useMultiplayerStore.setState({ isSpectator: true });
    useGameStore.setState({
      gameMode: "spectate",
      gameState: createGameState(waitingFor),
      waitingFor,
    });

    render(<OpponentSeatHeader playerId={1} />);

    fireEvent.click(screen.getByTestId("opponent-seat-header-1"));

    expect(screen.queryByRole("button", { name: "Target Opp 2" })).not.toBeInTheDocument();
    expect(dispatchActionMock).not.toHaveBeenCalled();
  });

  // V12 row (c) — CR 723.1 turn control; CR 723.3: only control of the player
  // changes, so a controlled player is still the active player.
  // Real seat 0 pilots seat 1's turn, so
  // the perspective seat is 1 and seat 0 is rendered as an *opponent* header.
  // The prompt is addressed to seat 0 and offers seat 0: the actor gate resolves
  // the real seat and accepts, and the membership test resolves the rendered
  // seat and matches. The old per-surface `data.player === usePerspectivePlayerId()`
  // test refused this, so no surface offered the seat and no click could answer.
  describe("under a turn-control effect (CR 723.1 / CR 723.3)", () => {
    function turnControlState(waitingFor: WaitingFor) {
      return {
        ...createGameState(waitingFor),
        turn_decision_controller: 0,
        active_player: 1,
      };
    }

    it("offers the real seat that the perspective seat sees as an opponent", () => {
      const waitingFor = targetSelectionWaitingFor([0]);
      useGameStore.setState({
        gameState: turnControlState(waitingFor),
        waitingFor,
      });

      render(<OpponentSeatHeader playerId={0} />);

      fireEvent.click(screen.getByRole("button", { name: "Target Opp 1" }));

      expect(dispatchActionMock).toHaveBeenCalledWith({
        type: "ChooseTarget",
        data: { target: { Player: 0 } },
      });
    });

    // Paired negative: the same turn-control state where the engine names a seat
    // this header does not render. Without it, the row above could pass because
    // every header became clickable under turn control.
    it("stays inert when the engine names a seat this header does not render", () => {
      const waitingFor = targetSelectionWaitingFor([1]);
      useGameStore.setState({
        gameState: turnControlState(waitingFor),
        waitingFor,
      });

      render(<OpponentSeatHeader playerId={0} />);

      fireEvent.click(screen.getByTestId("opponent-seat-header-0"));

      expect(screen.queryByRole("button", { name: "Target Opp 1" })).not.toBeInTheDocument();
      expect(dispatchActionMock).not.toHaveBeenCalled();
    });
  });

  describe("teammate indicator", () => {
    function teamGameState(waitingFor: WaitingFor) {
      return {
        ...createGameState(waitingFor),
        format_config: buildFormatConfig({ format: "TwoHeadedGiant", team_based: true }),
        derived: { teammates: { 0: [1], 1: [0], 2: [3], 3: [2] } },
      };
    }

    it("tags a 2HG teammate with the Ally pill and emerald chrome", () => {
      const waitingFor = targetSelectionWaitingFor([]);
      useGameStore.setState({ gameState: teamGameState(waitingFor), waitingFor });

      render(<OpponentSeatHeader playerId={1} />);

      // The local seat is 0 in this file's harness, so seat 1 is its teammate.
      expect(screen.getByText("Ally")).toBeInTheDocument();
      // Reach guard: the tag annotates the name, it does not replace it.
      expect(screen.getByText("Opp 2")).toBeInTheDocument();
      expect(screen.getByTestId("opponent-seat-header-1").className).toContain(
        "border-emerald-400/40",
      );
    });

    it("tags nothing on the opposing team", () => {
      const waitingFor = targetSelectionWaitingFor([]);
      useGameStore.setState({ gameState: teamGameState(waitingFor), waitingFor });

      render(<OpponentSeatHeader playerId={2} />);

      expect(screen.queryByText("Ally")).not.toBeInTheDocument();
      expect(screen.getByTestId("opponent-seat-header-2").className).not.toContain(
        "border-emerald-400/40",
      );
    });

    it("tags nothing outside team formats", () => {
      const waitingFor = targetSelectionWaitingFor([]);
      useGameStore.setState({ gameState: createGameState(waitingFor), waitingFor });

      render(<OpponentSeatHeader playerId={1} />);

      expect(screen.queryByText("Ally")).not.toBeInTheDocument();
    });

    it("tags nothing when derived membership is missing, even on pair seats", () => {
      const waitingFor = targetSelectionWaitingFor([]);
      useGameStore.setState({
        gameState: {
          ...createGameState(waitingFor),
          format_config: buildFormatConfig({ format: "TwoHeadedGiant", team_based: true }),
        },
        waitingFor,
      });

      const { unmount } = render(<OpponentSeatHeader playerId={1} />);

      // Pair seat 1 would read as a teammate under seat arithmetic; absent
      // derived data means no teammates, so no pill.
      expect(screen.queryByText("Ally")).not.toBeInTheDocument();
      unmount();

      // Reach guard: the same seat tags once the engine projection arrives.
      useGameStore.setState({ gameState: teamGameState(waitingFor), waitingFor });
      render(<OpponentSeatHeader playerId={1} />);
      expect(screen.getByText("Ally")).toBeInTheDocument();
    });

    // Structural proof: jsdom cannot cascade Tailwind, so chrome exclusivity
    // is asserted on the root element's own class list. The Ally pill and
    // the online dot carry emerald by design and must not leak into the
    // verdict, hence the root scoping on every assertion below.
    it("renders a neutral teammate with emerald chrome and no competing base pair", () => {
      const waitingFor = targetSelectionWaitingFor([]);
      useGameStore.setState({ gameState: teamGameState(waitingFor), waitingFor });

      render(<OpponentSeatHeader playerId={1} />);

      const root = screen.getByTestId("opponent-seat-header-1").className;
      expect(root).toContain("border-emerald-400/40");
      expect(root).toContain("bg-emerald-950/25");
      expect(root).not.toContain("border-white/8");
      expect(root).not.toContain("bg-slate-950/64");
    });

    it("prefers the turn accent over teammate chrome on the teammate's turn", () => {
      const waitingFor = targetSelectionWaitingFor([]);
      useGameStore.setState({
        gameState: {
          ...teamGameState(waitingFor),
          active_player: 1,
          derived: { ...teamGameState(waitingFor).derived, turn: { owner: { type: "Individual", data: 1 } } },
        },
        waitingFor,
      });

      render(<OpponentSeatHeader playerId={1} />);

      const root = screen.getByTestId("opponent-seat-header-1").className;
      expect(root).toContain("border-rose-300/70");
      // The turn mark is the rose border plus the seat-colour name plate; the
      // old rose fill and bar are gone.
      expect(root).not.toContain("bg-rose-950/58");
      expect(root).not.toContain("border-emerald-400/40");
      expect(root).not.toContain("bg-emerald-950/25");
    });

    it("marks a targeted teammate with the ring and no teammate fill", () => {
      const waitingFor = targetSelectionWaitingFor([1]);
      useGameStore.setState({ gameState: teamGameState(waitingFor), waitingFor });

      render(<OpponentSeatHeader playerId={1} />);

      const root = screen.getByTestId("opponent-seat-header-1").className;
      expect(root).toContain("ring-1");
      // A legal target wears the dashed lime mark the board and zones use.
      expect(root).toContain("ring-lime-300/60");
      expect(root).toContain("border-dashed");
      expect(root).not.toContain("border-emerald-400/40");
      expect(root).not.toContain("bg-emerald-950/25");
    });
  });
});
