import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { WaitingFor } from "../../../adapter/types.ts";
import { CoinFlipKeepModal } from "../cardChoice/libraryModals.tsx";

const dispatchMock = vi.fn();

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

type Sets = Extract<WaitingFor, { type: "CoinFlipKeepChoice" }>["data"]["sets"];

function mount(sets: Sets) {
  render(<CoinFlipKeepModal data={{ player: 0, sets }} />);
}

function pick(flip: number, coin: number) {
  const row = screen.getByRole("group", { name: `Flip ${flip}` });
  fireEvent.click(within(row).getAllByRole("button")[coin - 1]);
}

const confirm = () => screen.getByRole("button", { name: /confirm/i });

describe("CoinFlipKeepModal", () => {
  beforeEach(() => dispatchMock.mockClear());
  afterEach(() => cleanup());

  it("keeps a coin of a single flip with one click", () => {
    mount([["Won", "Lost"]]);
    expect(screen.queryByRole("button", { name: /confirm/i })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: /tails/i }));

    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({
      type: "SelectCoinFlips",
      data: { keep_indices: [1] },
    });
  });

  it("shows every flip and sends one coin of each together", () => {
    mount([
      ["Won", "Lost"],
      ["Lost", "Won"],
      ["Won", "Lost"],
    ]);
    expect(screen.getAllByRole("group", { name: /^Flip \d$/ })).toHaveLength(3);

    pick(1, 1);
    pick(3, 2);
    expect(confirm()).toBeDisabled();
    expect(dispatchMock).not.toHaveBeenCalled();

    pick(2, 2);
    // A pick can be changed until it is sent.
    pick(3, 1);
    fireEvent.click(confirm());

    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({
      type: "SelectCoinFlips",
      data: { keep_indices: [0, 1, 0] },
    });
  });

  it("asks nothing for a flip with one coin", () => {
    mount([["Lost"], ["Won", "Lost"]]);

    pick(2, 1);
    fireEvent.click(confirm());

    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({
      type: "SelectCoinFlips",
      data: { keep_indices: [0, 0] },
    });
  });
});
