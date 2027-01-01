import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";

const dispatch = vi.fn<(action: GameAction) => void>();
vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatch,
}));

type AuctionData = Extract<WaitingFor, { type: "AuctionBid" }>["data"];

function prompt(data: Partial<AuctionData> = {}, identity?: string) {
  const gameState = gameStateFactory.withPlayers(0, 1, 2).auctionBid(data)
    .build({ derived: { waiting_for_identity: identity } });
  setGameStoreForTest({ gameMode: "online", gameState });
}

const standing = {
  high: { bidder: 1, amount: 4 },
  bidders: [0, 2, 1],
  outstanding: [0, 2],
};

beforeEach(() => {
  useMultiplayerStore.setState({ activePlayerId: 0 });
});

afterEach(() => {
  cleanup();
  dispatch.mockClear();
  useGameStore.setState(useGameStore.getInitialState());
  useMultiplayerStore.setState(useMultiplayerStore.getInitialState());
});

describe("AuctionBidModal via CardChoiceModal", () => {
  it("requires an opening bid and submits zero as a number", () => {
    prompt();
    render(<CardChoiceModal />);
    expect(screen.getByText("Choose your opening bid")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Decline" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Bid" }));
    expect(dispatch).toHaveBeenCalledWith({ type: "SubmitBid", data: { amount: 0 } });
  });

  it("shows the standing bid and pending seats and honors both published bounds", () => {
    // Deliberately leave a gap above the high bid to detect a locally computed minimum.
    prompt({ ...standing, raise: { kind: "Number", min: 8, max: 50 } });
    render(<CardChoiceModal />);
    expect(screen.getByText("High bid: 4 by Seat 2")).toBeInTheDocument();
    expect(screen.getByText("Still to respond: Seat 1 and Seat 3")).toBeInTheDocument();
    const input = screen.getByRole("textbox");
    const bid = screen.getByRole("button", { name: "Bid" });
    expect(input).toHaveValue("8");
    for (const value of ["7", "51"]) {
      fireEvent.change(input, { target: { value } });
      expect(bid).toBeDisabled();
      fireEvent.keyDown(input, { key: "Enter" });
    }
    expect(dispatch).not.toHaveBeenCalled();
    fireEvent.change(input, { target: { value: "8" } });
    fireEvent.click(bid);
    expect(dispatch).toHaveBeenCalledWith({ type: "SubmitBid", data: { amount: 8 } });
  });

  it("can decline a standing bid even with an empty entry", () => {
    prompt({ ...standing, raise: { kind: "Number", min: 5, max: 4294967295 } });
    render(<CardChoiceModal />);
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "" } });
    fireEvent.click(screen.getByRole("button", { name: "Decline" }));
    expect(dispatch).toHaveBeenCalledWith({ type: "SubmitBid", data: { amount: null } });
  });

  it("offers only Decline when the engine supplies no raise", () => {
    prompt({ ...standing, high: { bidder: 1, amount: 4294967295 }, raise: null });
    render(<CardChoiceModal />);
    expect(screen.getByText("High bid: 4294967295 by Seat 2")).toBeInTheDocument();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByRole("button", { name: "Bid" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Decline" }));
    expect(dispatch).toHaveBeenCalledWith({ type: "SubmitBid", data: { amount: null } });
  });

  it("accepts u32::MAX by keyboard regardless of life total", () => {
    prompt();
    render(<CardChoiceModal />);
    const input = screen.getByRole("textbox");
    fireEvent.change(input, { target: { value: "4294967295" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(dispatch).toHaveBeenCalledExactlyOnceWith({ type: "SubmitBid", data: { amount: 4294967295 } });
  });

  it("names the controller when a substitute opens the auction", () => {
    prompt({ controller: 2 });
    render(<CardChoiceModal />);
    expect(screen.getByText("Choose the opening bid for Seat 3")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Decline" })).toBeNull();
  });

  it("resets a draft for a new prompt even with the same numeric domain", () => {
    prompt({}, "first");
    render(<CardChoiceModal />);
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "31" } });
    expect(screen.getByRole("textbox")).toHaveValue("31");
    prompt({}, "second");
    expect(screen.getByRole("textbox")).toHaveValue("0");
  });

  it("hides the auction controls from a non-deciding controller", () => {
    prompt({ player: 1 });
    render(<CardChoiceModal />);
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByRole("button", { name: "Bid" })).toBeNull();
  });
});
