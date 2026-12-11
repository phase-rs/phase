/**
 * Runtime tests for TurnStatusLine — the persistent "who has priority / why"
 * narration. Renders the real component against real i18n + Zustand stores and
 * asserts on the user-visible English copy, so framing bugs (e.g. "Your
 * priority" shown to a spectator) are caught at the rendered-text level.
 */
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { Phase, StackEntry, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { usePriorityAttentionStore } from "../../../stores/priorityAttentionStore.ts";
import {
  buildGameState,
  buildStackEntry,
  targetSelectionWaitingForFactory,
  waitingForFactory,
} from "../../../test/factories/gameStateFactory.ts";
import { envelopeAutoPass, passTurnEnvelopes } from "../../../test/factories/passTurnEnvelopes.ts";
import { TurnStatusLine } from "../TurnStatusLine.tsx";

function createGameState(o: { active_player?: number; phase?: Phase; stack?: StackEntry[] } = {}) {
  return buildGameState({
    active_player: o.active_player ?? 0,
    phase: o.phase ?? "PreCombatMain",
    priority_player: o.active_player ?? 0,
    next_object_id: 100,
    stack: o.stack ?? [],
    turn_decision_controller: o.active_player ?? 0,
  });
}

const ONE_STACK_ENTRY = [buildStackEntry({ id: 50 })];
const initialVisualPreference = usePreferencesStore.getState().priorityAlertVisual;

function setup(opts: { seat: number; waitingFor: WaitingFor; state?: Parameters<typeof createGameState>[0]; spectate?: boolean }) {
  useGameStore.setState({
    gameMode: opts.spectate ? "spectate" : "online",
    gameState: createGameState(opts.state),
    waitingFor: opts.waitingFor,
  });
  useMultiplayerStore.setState({
    activePlayerId: opts.seat,
    isSpectator: opts.spectate ?? false,
    playerNames: new Map([[1, "Sorin"]]),
  });
}

describe("TurnStatusLine", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false, playerNames: new Map() });
    usePriorityAttentionStore.getState().publish({ cue: "none", chimeCount: 0 });
    usePreferencesStore.setState({ priorityAlertVisual: true });
  });
  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false, playerNames: new Map() });
    usePriorityAttentionStore.getState().publish({ cue: "none", chimeCount: 0 });
    usePreferencesStore.setState({ priorityAlertVisual: initialVisualPreference });
  });

  it("asks the attacking seat to choose attackers instead of naming priority", () => {
    setup({ seat: 0, waitingFor: { type: "DeclareAttackers", data: { player: 0, valid_attacker_ids: [] } } });
    render(<TurnStatusLine />);

    expect(screen.getByRole("status").textContent).toContain("Choose attackers");
  });

  // A running Pass turn is narrated as itself, for the seat that armed it only.
  it("says a Pass turn is running while the viewer's own request is armed", () => {
    setup({ seat: 0, waitingFor: { type: "Priority", data: { player: 1 } } });
    const state = createGameState({ active_player: 0 });
    useGameStore.setState({
      gameState: { ...state, auto_pass: { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } },
    });
    render(<TurnStatusLine />);

    expect(screen.getByRole("status").textContent).toContain("Passing turn");
  });

  it.each([
    { decision: "attackers", waitingFor: { type: "DeclareAttackers", data: { player: 0, valid_attacker_ids: [101] } }, expected: "Choose attackers" },
    { decision: "blockers", waitingFor: { type: "DeclareBlockers", data: { player: 0, valid_blocker_ids: [], valid_block_targets: {} } }, expected: "Your priority" },
    { decision: "targets", waitingFor: targetSelectionWaitingForFactory.forPlayer(0).build(), expected: "Your priority" },
  ] satisfies { decision: string; waitingFor: WaitingFor; expected: string }[])(
    "keeps the viewer's $decision prompt while Pass turn remains armed",
    ({ waitingFor, expected }) => {
      setup({ seat: 0, waitingFor });
      const state = createGameState();
      useGameStore.setState({
        gameState: { ...state, auto_pass: { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } },
      });
      render(<TurnStatusLine />);

      expect(screen.getByRole("status")).toHaveTextContent(expected);
      expect(screen.getByRole("status")).not.toHaveTextContent("Passing turn");
    },
  );

  it.each([
    { request: "not armed", envelope: null },
    { request: "held for a response", envelope: passTurnEnvelopes.heldOwnSeat },
  ])("shows ordinary priority when Pass turn is $request", ({ envelope }) => {
    setup({ seat: 0, waitingFor: waitingForFactory.priority(0).build(), state: { stack: ONE_STACK_ENTRY } });
    if (envelope) {
      useGameStore.setState({
        gameState: { ...createGameState({ stack: ONE_STACK_ENTRY }), auto_pass: envelopeAutoPass(envelope) },
        viewerInteraction: envelope.viewerInteraction,
      });
    }
    render(<TurnStatusLine />);

    expect(within(screen.getByRole("status")).getByText("Your priority", { exact: true })).toBeVisible();
  });

  it("shows ordinary priority at a window the engine stopped at while the request stays armed", () => {
    const envelope = passTurnEnvelopes.plainOwnRequest;
    setup({ seat: 0, waitingFor: waitingForFactory.priority(0).build(), state: { stack: ONE_STACK_ENTRY } });
    useGameStore.setState({
      gameState: { ...createGameState({ stack: ONE_STACK_ENTRY }), auto_pass: envelopeAutoPass(envelope) },
      viewerInteraction: envelope.viewerInteraction,
      autoPassRecommended: false,
    });
    render(<TurnStatusLine />);

    expect(screen.getByRole("status").textContent).toContain("Your priority");
    expect(screen.getByRole("status").textContent).not.toContain("Passing turn");
  });

  it("does not say a controlled seat's delegated request is running while its controller decides", () => {
    const envelope = passTurnEnvelopes.delegatedControlled;
    setup({ seat: 1, waitingFor: waitingForFactory.priority(1).build(), state: { stack: ONE_STACK_ENTRY } });
    useGameStore.setState({
      gameState: { ...createGameState({ stack: ONE_STACK_ENTRY }), auto_pass: envelopeAutoPass(envelope) },
      viewerInteraction: envelope.viewerInteraction,
      autoPassRecommended: false,
    });
    render(<TurnStatusLine />);

    expect(screen.getByRole("status").textContent).not.toContain("Passing turn");
  });

  it("says a Pass turn is running at the viewer's own window while the engine recommends passing", () => {
    setup({ seat: 0, waitingFor: waitingForFactory.priority(0).build() });
    useGameStore.setState({
      gameState: { ...createGameState(), auto_pass: { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } },
      autoPassRecommended: true,
    });
    render(<TurnStatusLine />);

    expect(screen.getByRole("status").textContent).toContain("Passing turn");
  });

  it("does not say so for another seat's request", () => {
    setup({ seat: 0, waitingFor: { type: "Priority", data: { player: 1 } } });
    const state = createGameState({ active_player: 0 });
    useGameStore.setState({
      gameState: { ...state, auto_pass: { 1: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } },
    });
    render(<TurnStatusLine />);

    expect(screen.getByRole("status")).not.toHaveTextContent("Passing turn");
  });

  // The consent dialog is the prompt; calling it priority, or naming the
  // representative as who is awaited (CR 723.5), would both be wrong.
  it.each([
    ["the representative", { seat: 0 }, false],
    ["another seat", { seat: 1 }, false],
    ["a spectator", { seat: 0, spectate: true }, false],
    ["the client holding the answers", { seat: 1 }, true],
  ])("shows %s no status line for the consent prompt", (_who, viewer, answers) => {
    setup({
      ...viewer,
      waitingFor: { type: "ResolveAllConsent", data: { epoch: 1, representative: 0 } },
    });
    useGameStore.setState({
      legalActions: answers
        ? [{ type: "RespondResolveAllConsent", data: { epoch: 1, decision: { type: "Grant" } } }]
        : [],
    });
    render(<TurnStatusLine />);
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
  });

  it("announces the local player's own priority with the phase reason", () => {
    setup({ seat: 0, waitingFor: { type: "Priority", data: { player: 0 } }, state: { active_player: 0 } });
    render(<TurnStatusLine />);
    const region = screen.getByRole("status");
    expect(region).toHaveTextContent("Your priority");
    // The reason sentence lives in the GameplayTooltip, which now portals to
    // document.body (escaping the card/overlay stacking context), so assert it
    // on the tooltip element rather than as inline text of the status region.
    expect(screen.getByRole("tooltip", { hidden: true })).toHaveTextContent(
      "Your priority — main phase",
    );
    expect(region).toHaveAttribute("aria-live", "polite");
  });

  it("names the opponent we are waiting on, with the stack reason", () => {
    setup({
      seat: 0,
      waitingFor: { type: "Priority", data: { player: 1 } },
      state: { active_player: 0, stack: ONE_STACK_ENTRY },
    });
    render(<TurnStatusLine />);
    expect(screen.getByRole("status")).toHaveTextContent("Waiting for Sorin");
    expect(screen.getByRole("tooltip", { hidden: true })).toHaveTextContent(
      "Waiting for Sorin — responding to the stack",
    );
  });

  it("compact: shows only a dot and the waited-on name, and still announces the sentence", () => {
    setup({ seat: 0, waitingFor: { type: "Priority", data: { player: 1 } }, state: { active_player: 1 } });
    render(<TurnStatusLine compact />);
    // The sentence moves to screen-reader text; the visible name is hidden from
    // assistive tech so the live region does not read the name twice. (The
    // reason tooltip portals to document.body, outside the region.)
    const region = screen.getByRole("status");
    expect(region).toHaveTextContent("Waiting for Sorin");
    expect(within(region).getByText("Sorin", { ignore: ".sr-only *" })).toHaveAttribute(
      "aria-hidden",
      "true",
    );
  });

  it("compact: names the local player as You on their own decision", () => {
    setup({ seat: 0, waitingFor: { type: "Priority", data: { player: 0 } }, state: { active_player: 0 } });
    render(<TurnStatusLine compact />);
    const region = screen.getByRole("status");
    expect(region).toHaveTextContent("Your priority");
    expect(within(region).getByText("You")).toHaveAttribute("aria-hidden", "true");
  });

  it("never frames the decision as the spectator's own", () => {
    setup({ seat: 0, waitingFor: { type: "Priority", data: { player: 0 } }, spectate: true });
    render(<TurnStatusLine />);
    const region = screen.getByRole("status");
    expect(region).not.toHaveTextContent("Your priority");
    expect(region).toHaveTextContent(/Waiting for/);
  });

  it("renders nothing when no decision is pending", () => {
    setup({ seat: 0, waitingFor: { type: "GameOver", data: { winner: 0 } } });
    render(<TurnStatusLine />);
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("tracks pending attention, escalation, dismissal, and the visual preference", () => {
    setup({ seat: 0, waitingFor: { type: "Priority", data: { player: 0 } } });
    render(<TurnStatusLine />);
    const region = screen.getByRole("status");
    expect(region).not.toHaveClass("priority-attention-glow");

    act(() => usePriorityAttentionStore.getState().publish({ cue: "announced", chimeCount: 1 }));
    expect(region).toHaveClass("priority-attention-glow");
    expect(region).not.toHaveClass("priority-attention-glow-escalated");

    act(() => usePriorityAttentionStore.getState().publish({ cue: "reminded", chimeCount: 1 }));
    expect(region).toHaveClass("priority-attention-glow", "priority-attention-glow-escalated");

    act(() => usePreferencesStore.getState().setPriorityAlertVisual(false));
    expect(region).not.toHaveClass("priority-attention-glow");
    expect(region).not.toHaveClass("priority-attention-glow-escalated");

    act(() => usePreferencesStore.getState().setPriorityAlertVisual(true));
    expect(region).toHaveClass("priority-attention-glow", "priority-attention-glow-escalated");

    act(() => usePriorityAttentionStore.getState().publish({ cue: "none", chimeCount: 1 }));
    expect(region).not.toHaveClass("priority-attention-glow");
    expect(region).not.toHaveClass("priority-attention-glow-escalated");
  });

  it("outlines the local player's own decision, pulsing only while the Glow preference is on", () => {
    setup({ seat: 0, waitingFor: { type: "Priority", data: { player: 0 } } });
    render(<TurnStatusLine />);
    const region = screen.getByRole("status");
    expect(region).toHaveTextContent("Your priority");
    // The border holds for the whole decision, independent of the attention cue.
    expect(region).toHaveClass("priority-turn-border", "priority-turn-border-pulse");

    act(() => usePreferencesStore.getState().setPriorityAlertVisual(false));
    expect(region).toHaveClass("priority-turn-border");
    expect(region).not.toHaveClass("priority-turn-border-pulse");

    act(() => usePreferencesStore.getState().setPriorityAlertVisual(true));
    act(() => usePriorityAttentionStore.getState().publish({ cue: "reminded", chimeCount: 1 }));
    expect(region).toHaveClass(
      "priority-turn-border",
      "priority-turn-border-pulse",
      "priority-attention-glow",
    );
  });

  it("outlines a non-priority decision of the local player too", () => {
    setup({ seat: 0, waitingFor: targetSelectionWaitingForFactory.forPlayer(0).build() });
    render(<TurnStatusLine />);
    const region = screen.getByRole("status");
    expect(region).toHaveTextContent("Your priority");
    expect(region).toHaveClass("priority-turn-border");
  });

  it.each([
    { player: 1, spectate: false },
    { player: 0, spectate: true },
  ])("never cues another player's decision or a spectator ($player, $spectate)", ({ player, spectate }) => {
    setup({ seat: 0, waitingFor: { type: "Priority", data: { player } }, spectate });
    usePriorityAttentionStore.getState().publish({ cue: "reminded", chimeCount: 1 });
    render(<TurnStatusLine />);
    const region = screen.getByRole("status");
    expect(region).toHaveTextContent(/Waiting for/);
    expect(region).not.toHaveClass("priority-attention-glow");
    expect(region).not.toHaveClass("priority-attention-glow-escalated");
    expect(region).not.toHaveClass("priority-turn-border");
    expect(region).not.toHaveClass("priority-turn-border-pulse");
  });
});
