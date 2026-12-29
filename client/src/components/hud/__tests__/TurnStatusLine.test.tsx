/**
 * Runtime tests for TurnStatusLine — the persistent "who has priority / why"
 * narration. Renders the real component against real i18n + Zustand stores and
 * asserts on the user-visible English copy, so framing bugs (e.g. "Your
 * priority" shown to a spectator) are caught at the rendered-text level.
 */
import { act, cleanup, render, screen, within } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import i18n from "../../../i18n";
import type { Phase, StackEntry, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { usePriorityAttentionStore } from "../../../stores/priorityAttentionStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import {
  buildGameState,
  buildPlayers,
  buildStackEntry,
  targetSelectionWaitingForFactory,
  waitingForFactory,
} from "../../../test/factories/gameStateFactory.ts";
import { envelopeAutoPass, passTurnEnvelopes } from "../../../test/factories/passTurnEnvelopes.ts";
import { GameBoard } from "../../board/GameBoard.tsx";
import { OpponentHud } from "../OpponentHud.tsx";
import { TurnStatusLine } from "../TurnStatusLine.tsx";

vi.mock("../../board/ArchenemyPanel.tsx", () => ({ ArchenemyPanel: () => null }));
vi.mock("../../board/PlanechasePanel.tsx", () => ({ PlanechasePanel: () => null }));
vi.mock("../../board/CombatLine.tsx", () => ({ CombatLine: () => null }));
vi.mock("../../board/PlayerArea.tsx", () => ({
  PlayerArea: ({ playerId }: { playerId: number }) => <div data-testid={`player-area-${playerId}`} />,
}));
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("../../hand/OpponentHand.tsx", () => ({ OpponentHand: () => null }));
vi.mock("../../zone/ExilePile.tsx", () => ({ ExilePile: () => null }));
vi.mock("../../zone/GraveyardPile.tsx", () => ({ GraveyardPile: () => null }));
vi.mock("../../zone/LibraryPile.tsx", () => ({ LibraryPile: () => null }));

function createGameState(o: {
  active_player?: number;
  phase?: Phase;
  stack?: StackEntry[];
  seats?: number;
} = {}) {
  const seatOrder = Array.from({ length: o.seats ?? 2 }, (_, id) => id);
  return buildGameState({
    active_player: o.active_player ?? 0,
    phase: o.phase ?? "PreCombatMain",
    priority_player: o.active_player ?? 0,
    next_object_id: 100,
    stack: o.stack ?? [],
    turn_decision_controller: o.active_player ?? 0,
    players: buildPlayers(seatOrder),
    seat_order: seatOrder,
  });
}

const ONE_STACK_ENTRY = [buildStackEntry({ id: 50 })];
const LITERAL_NAMES = ["<b>Ann</b>", "<0>Ann</0>", "a < b", "Tom & Jerry"];
const initialVisualPreference = usePreferencesStore.getState().priorityAlertVisual;

function setup(opts: {
  seat: number;
  waitingFor: WaitingFor;
  state?: Parameters<typeof createGameState>[0];
  spectate?: boolean;
  playerName?: string;
  secondOpponentName?: string;
}) {
  const playerNames = new Map([[1, opts.playerName ?? "Sorin"]]);
  if (opts.secondOpponentName) playerNames.set(2, opts.secondOpponentName);
  useGameStore.setState({
    gameMode: opts.spectate ? "spectate" : "online",
    gameState: createGameState(opts.state),
    waitingFor: opts.waitingFor,
  });
  useMultiplayerStore.setState({
    activePlayerId: opts.seat,
    isSpectator: opts.spectate ?? false,
    playerNames,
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
  });

  // The consent dialog is the prompt; calling it priority, or naming the
  // representative as who is awaited (CR 724.5), would both be wrong.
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

  it.each(LITERAL_NAMES)("renders %s literally in the waiting pill and compact announcement", (name) => {
    setup({ seat: 0, waitingFor: waitingForFactory.priority(1).build() });
    useMultiplayerStore.setState({ playerNames: new Map([[1, name]]) });
    const { rerender } = render(<TurnStatusLine />);
    expect(screen.getByRole("status").textContent).toBe(`Waiting for ${name}`);

    rerender(<TurnStatusLine compact />);
    expect(screen.getByRole("status").querySelector(".sr-only")?.textContent).toBe(`Waiting for ${name}`);

    const announcedName = () => within(screen.getByRole("status")).getByText(name, { ignore: "[aria-hidden]" });
    const original = announcedName();
    rerender(<TurnStatusLine compact />);
    expect(announcedName()).toBe(original);
  });

  it.each(LITERAL_NAMES)("renders %s literally in the waiting reason tooltip", (name) => {
    setup({ seat: 0, waitingFor: waitingForFactory.priority(1).build(), state: { stack: ONE_STACK_ENTRY } });
    useMultiplayerStore.setState({ playerNames: new Map([[1, name]]) });
    render(<TurnStatusLine compact />);
    expect(screen.getByRole("tooltip", { hidden: true }).textContent).toBe(
      `Waiting for ${name} — responding to the stack`,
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

const LOCALIZED_STATUS = [
  { language: "de", playerName: "Sorin", waiting: "Warten auf Sorin", stackTooltip: "Warten auf Sorin — auf den Stapel reagieren", declareTooltip: "Warten auf Sorin — Angreifer deklarieren", thinkingTooltip: "Warten auf Sorin — Entscheidung treffen", seatDeclareAttackers: "Deklariert Angreifer", seatThinking: "Überlegt" },
  { language: "es", playerName: "Sorin", waiting: "Esperando a Sorin", stackTooltip: "Esperando a Sorin — respondiendo a la pila", declareTooltip: "Esperando a Sorin — declarando atacantes", thinkingTooltip: "Esperando a Sorin — decidiendo", seatDeclareAttackers: "Declarando atacantes", seatThinking: "Pensando" },
  { language: "fr", playerName: "Alice", waiting: "En attente : Alice", stackTooltip: "En attente : Alice — réponse à la pile", declareTooltip: "En attente : Alice — déclaration des attaquants", thinkingTooltip: "En attente : Alice — réflexion", seatDeclareAttackers: "Déclaration des attaquants", seatThinking: "Réflexion" },
  { language: "it", playerName: "Sorin", waiting: "In attesa di Sorin", stackTooltip: "In attesa di Sorin — risposta alla pila", declareTooltip: "In attesa di Sorin — dichiarazione degli attaccanti", thinkingTooltip: "In attesa di Sorin — decidendo", seatDeclareAttackers: "Dichiarazione degli attaccanti", seatThinking: "Pensando" },
  { language: "pl", playerName: "Michał", waiting: "Oczekiwanie na gracza: Michał", stackTooltip: "Oczekiwanie na gracza: Michał — odpowiadanie na stos", declareTooltip: "Oczekiwanie na gracza: Michał — deklarowanie atakujących", thinkingTooltip: "Oczekiwanie na gracza: Michał — podejmowanie decyzji", seatDeclareAttackers: "Deklarowanie atakujących", seatThinking: "Podejmowanie decyzji" },
  { language: "pt", playerName: "Sorin", waiting: "Aguardando Sorin", stackTooltip: "Aguardando Sorin — respondendo à pilha", declareTooltip: "Aguardando Sorin — declarando atacantes", thinkingTooltip: "Aguardando Sorin — decidindo", seatDeclareAttackers: "Declarando atacantes", seatThinking: "Pensando" },
] as const;

function hover(element: Element) {
  act(() => {
    const move = new Event("pointermove");
    Object.assign(move, { pointerType: "mouse" });
    element.dispatchEvent(move);
  });
}

describe("TurnStatusLine — localized status", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false, playerNames: new Map() });
    usePriorityAttentionStore.getState().publish({ cue: "none", chimeCount: 0 });
    usePreferencesStore.setState({ priorityAlertVisual: true });
  });
  afterEach(async () => {
    cleanup();
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false, playerNames: new Map() });
    usePriorityAttentionStore.getState().publish({ cue: "none", chimeCount: 0 });
    usePreferencesStore.setState({ priorityAlertVisual: initialVisualPreference });
    await act(async () => { usePreferencesStore.getState().setLanguage("en"); });
    await vi.waitFor(() => expect(i18n.language).toBe("en"));
  });

  it.each(LOCALIZED_STATUS)(
    "shows the translated waiting line and hovered tooltip in $language",
    async ({ language, playerName, waiting, stackTooltip }) => {
      await act(async () => { usePreferencesStore.getState().setLanguage(language); });
      await vi.waitFor(() => expect(i18n.language).toBe(language));
      setup({ seat: 0, waitingFor: { type: "Priority", data: { player: 1 } }, state: { active_player: 0, stack: ONE_STACK_ENTRY }, playerName });
      render(<TurnStatusLine />);

      const region = screen.getByRole("status");
      expect(region).toHaveTextContent(waiting);
      hover(region);
      const tooltip = screen.getByRole("tooltip");
      expect(tooltip).toBeVisible();
      expect(tooltip).toHaveTextContent(stackTooltip);
    },
  );

  it.each(LOCALIZED_STATUS)(
    "shows the translated split seat labels and the duel thinking line in $language",
    async ({ language, playerName, waiting, declareTooltip, thinkingTooltip, seatDeclareAttackers }) => {
      await act(async () => { usePreferencesStore.getState().setLanguage(language); });
      await vi.waitFor(() => expect(i18n.language).toBe(language));
      setup({
        seat: 0,
        waitingFor: waitingForFactory.declareAttackers({ player: 1, valid_attacker_ids: [101] }).build(),
        state: { active_player: 1, phase: "DeclareAttackers", seats: 3 },
        playerName,
        secondOpponentName: "Nissa",
      });
      render(<TurnStatusLine />);

      const region = screen.getByRole("status");
      expect(region).toHaveTextContent(waiting);
      hover(region);
      expect(screen.getByRole("tooltip")).toHaveTextContent(declareTooltip);

      cleanup();
      useUiStore.setState({ focusedOpponent: 1 });
      render(<GameBoard effectiveMultiplayerBoardLayout="split" />);
      const waitingPane = screen.getByTestId("opponent-seat-pane-1");
      expect(within(waitingPane).getByTestId("opponent-seat-header-1")).toHaveTextContent(playerName);
      expect(within(screen.getByTestId("opponent-seat-pane-2")).getByTestId("opponent-seat-header-2")).toHaveTextContent("Nissa");
      expect(screen.getByTestId("seat-waiting-reason-1")).toHaveTextContent(seatDeclareAttackers);
      expect(screen.queryByTestId("seat-waiting-reason-2")).toBeNull();

      cleanup();
      setup({ seat: 0, waitingFor: { type: "ScryChoice", data: { player: 1, cards: [] } }, state: { active_player: 0 }, playerName });
      render(<TurnStatusLine />);
      const duelRegion = screen.getByRole("status");
      expect(duelRegion).toHaveTextContent(waiting);
      hover(duelRegion);
      expect(screen.getByRole("tooltip")).toHaveTextContent(thinkingTooltip);
    },
  );

  it.each([
    { players: 2, waitingFor: { type: "ScryChoice", data: { player: 1, cards: [] } }, waiting: "Warten auf Sorin", tooltip: "Warten auf Sorin — Entscheidung treffen" },
    { players: 3, waitingFor: { type: "ScryChoice", data: { player: 1, cards: [] } }, waiting: "Warten auf Sorin", tooltip: "Warten auf Sorin — Entscheidung treffen" },
    { players: 2, waitingFor: { type: "ScryChoice", data: { player: 0, cards: [] } }, waiting: "Du hast Priorität", tooltip: "Du hast Priorität — Entscheidung treffen" },
  ] satisfies { players: number; waitingFor: WaitingFor; waiting: string; tooltip: string }[])(
    "reads the German thinking phrase when $waiting ($players players)",
    async ({ players, waitingFor, waiting, tooltip }) => {
      await act(async () => { usePreferencesStore.getState().setLanguage("de"); });
      await vi.waitFor(() => expect(i18n.language).toBe("de"));
      setup({ seat: 0, waitingFor, state: { active_player: 0, seats: players } });
      render(<TurnStatusLine />);

      const region = screen.getByRole("status");
      expect(region).toHaveTextContent(waiting);
      hover(region);
      expect(screen.getByRole("tooltip")).toHaveTextContent(tooltip);
    },
  );

  it("renders the translated trigger-order reason on the multiplayer opponent tab", async () => {
    await act(async () => { usePreferencesStore.getState().setLanguage("de"); });
    await vi.waitFor(() => expect(i18n.language).toBe("de"));
    setup({
      seat: 0,
      waitingFor: { type: "OrderTriggers", data: { player: 1, triggers: [] } },
      state: { active_player: 1, seats: 3 },
      playerName: "Sorin",
      secondOpponentName: "Nissa",
    });
    useUiStore.setState({ focusedOpponent: 1 });
    render(<OpponentHud />);

    const waitingTab = document.querySelector<HTMLButtonElement>('button[data-player-hud="1"]');
    expect(waitingTab).not.toBeNull();
    expect(within(waitingTab as HTMLElement).getByTitle("ausgelöste Fähigkeiten anordnen")).toHaveTextContent(
      "ausgelöste Fähigkeiten anordnen",
    );
  });
});
