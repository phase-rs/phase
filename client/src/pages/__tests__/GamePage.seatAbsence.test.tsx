/**
 * GamePage — the server's absence and return notices, sent through the page's
 * own `onWsEvent` to the real stores and popup.
 */
import type { ReactNode } from "react";
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router";

import { GamePage } from "../GamePage.tsx";
import { EMPTY_LEGAL_ACTIONS } from "../../adapter/types.ts";
import type { WsAdapterEvent } from "../../adapter/ws-adapter.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { playerToastKey, useMultiplayerStore } from "../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { gameStateFactory } from "../../test/factories/gameStateFactory.ts";

let onWsEvent: ((event: WsAdapterEvent) => void) | undefined;

vi.mock("../../providers/GameProvider.tsx", () => ({
  GameProvider: (props: { children: ReactNode; onWsEvent?: (event: WsAdapterEvent) => void }) => {
    onWsEvent = props.onWsEvent;
    return <>{props.children}</>;
  },
}));
vi.mock("../../game/dispatch.ts", () => ({
  dispatchAction: vi.fn(), dispatchResolveAll: vi.fn(), processRemoteUpdate: vi.fn(),
  restoreGameState: vi.fn(), currentSnapshot: new Map(),
}));
vi.mock("../../audio/useAudioContext.ts", () => ({ useAudioContext: vi.fn() }));
vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: null, isLoading: false }),
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
}));
vi.mock("../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null, useLocalizedCardName: (name: string) => name,
  useCardParseDetails: () => null, useCardRulings: () => [],
}));
vi.mock("../../components/board/BattlefieldBackground.tsx", () => ({ BattlefieldBackground: () => null }));
vi.mock("../../components/board/GameBoard.tsx", () => ({ GameBoard: () => null }));

const game = useGameStore.getState();
const multiplayer = useMultiplayerStore.getState();
const preferences = usePreferencesStore.getState();
const table = gameStateFactory.withPlayers(0, 1, 2, 3).priority(0).build();

/** The board of a four-seat server game, committed at `seq`. */
function showBoard(seq: number, eliminated: number[]) {
  useGameStore.setState({
    gameId: "seats",
    gameMode: "online",
    gameState: { ...table, eliminated_players: eliminated },
    waitingFor: table.waiting_for,
    lastCommittedSeq: seq,
  });
}

const send = (event: WsAdapterEvent) => act(() => onWsEvent?.(event));
/** The newest state of the running game when a notice arrives. */
const running = {
  state: { ...table, eliminated_players: [] },
  legalResult: EMPTY_LEGAL_ACTIONS,
  seq: 1,
};
const leaves = (playerId: number) =>
  send({ type: "opponentDisconnected", graceSeconds: 120, playerId, newestSnapshot: running });
const leavesBeforeTheStart = (playerId: number) =>
  send({ type: "opponentDisconnected", graceSeconds: 120, playerId });
const returns = (playerId: number) => send({ type: "opponentReconnected", playerId });
const awaited = () => [...useMultiplayerStore.getState().disconnectedPlayers].sort();
const toast = (seat: number) => useMultiplayerStore.getState().toasts.get(playerToastKey(seat))?.message;
const popup = () => screen.queryByText("Waiting for opponent to reconnect...");

beforeEach(() => {
  act(() => {
    showBoard(1, []);
    useMultiplayerStore.setState({
      activePlayerId: 0,
      isSpectator: false,
      playerNames: new Map([[1, "Ann"], [2, "Ben"], [3, "Cat"]]),
    });
    usePreferencesStore.setState({
      multiplayerBoardLayout: "focused",
      multiplayerSplitLayoutNudgeDismissed: true,
      animationSpeedMultiplier: 0,
    });
  });
  render(
    <MemoryRouter initialEntries={["/game/seats?mode=join"]}>
      <Routes><Route path="/game/:id" element={<GamePage />} /></Routes>
    </MemoryRouter>,
  );
});

afterEach(() => {
  cleanup();
  onWsEvent = undefined;
  act(() => {
    useGameStore.setState(game, true);
    useMultiplayerStore.setState(multiplayer, true);
    usePreferencesStore.setState(preferences, true);
  });
});

describe("GamePage — absent seats of a server game", () => {
  it("waits for the seat the server names", () => {
    leaves(3);

    expect(awaited()).toEqual([3]);
    expect(toast(3)).toContain("Cat");
    expect(popup()).toBeInTheDocument();
  });

  it("keeps the popup until every awaited seat is back", () => {
    leaves(2);
    leaves(3);

    returns(2);
    expect(awaited()).toEqual([3]);
    expect(toast(2)).toBeUndefined();
    expect(toast(3)).toContain("Cat");
    expect(popup()).toBeInTheDocument();

    returns(3);
    expect(popup()).toBeNull();
  });

  it("takes the popup down for a seat that returns under another number", () => {
    leavesBeforeTheStart(3);

    returns(2);
    expect(awaited()).toEqual([]);
    expect(popup()).toBeNull();
  });

  it("takes the popup down at the first return when another absent seat can be removed before the start", () => {
    leavesBeforeTheStart(2);
    leavesBeforeTheStart(3);

    returns(2);
    expect(popup()).toBeNull();
  });

  it("takes the popup down at the next return after this viewer's own reconnect", () => {
    leaves(2);
    leaves(3);
    // Seat 2 returned while this viewer was gone.
    send({ type: "reconnected", inGame: true });

    returns(3);
    expect(awaited()).toEqual([]);
    expect(popup()).toBeNull();
  });

  it("keeps the popup when a seat nobody awaits returns to a running game", () => {
    leaves(3);

    returns(2);
    expect(awaited()).toEqual([3]);
    expect(popup()).toBeInTheDocument();
  });

  it.each([
    { why: "this viewer plays on", before: [], after: [3] },
    { why: "only AI seats play on", before: [0], after: [0, 3] },
  ])("keeps a knocked-out seat's popup until the server ends the wait: $why", ({ before, after }) => {
    act(() => showBoard(2, before));
    leaves(3);

    act(() => showBoard(3, after));
    expect(toast(3)).toContain("Cat");
    expect(popup()).toBeInTheDocument();

    returns(3);
    expect(toast(3)).toBeUndefined();
    expect(popup()).toBeNull();
  });

  it.each([
    { why: "a human back in, the absent seat still out", before: [0, 1, 2], after: [2], returning: 1 },
    { why: "the absent seat back in", before: [], after: [], returning: 3 },
  ])("takes the popup down at the next return after an approved takeback: $why", ({ before, after, returning }) => {
    // Five seats: with 0, 1 and 2 out, two AI seats play on.
    const five = gameStateFactory.withPlayers(0, 1, 2, 3, 4).priority(0).build();
    const seen = (eliminated: number[]) => ({ ...running, state: { ...five, eliminated_players: eliminated } });
    send({ type: "opponentDisconnected", graceSeconds: 120, playerId: 2, newestSnapshot: seen(before) });
    send({ type: "takebackResolved", resolution: "approved", resolvedBy: 1 });
    expect(popup()).toBeInTheDocument();

    // The server never reports seat 2: it settled it while the returning seat was away.
    send({ type: "opponentReconnected", playerId: returning, newestSnapshot: seen(after) });
    expect(awaited()).toEqual([]);
    expect(popup()).toBeNull();
  });

  it("takes a knocked-out viewer's popup down when the game goes on with everyone in it back", () => {
    act(() => showBoard(2, [0]));
    leaves(2);
    leaves(3);
    act(() => showBoard(3, [0, 2]));
    expect(popup()).toBeInTheDocument();

    // The server never reports seat 2: it settled it while seat 3 was away.
    send({
      type: "opponentReconnected",
      playerId: 3,
      newestSnapshot: { ...running, state: { ...table, eliminated_players: [0, 2] }, seq: 3 },
    });
    expect(awaited()).toEqual([]);
    expect(popup()).toBeNull();
  });
});
