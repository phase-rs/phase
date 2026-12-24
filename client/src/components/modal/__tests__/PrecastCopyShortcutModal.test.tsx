import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, WaitingFor } from "../../../adapter/types.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { RespondToPrecastCopyShortcutModal } from "../PrecastCopyShortcutModal.tsx";

const dispatchMock = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...(await importOriginal<Record<string, unknown>>()),
  dispatchAction: dispatchMock,
}));

const EPOCH = 7;
const BREAKPOINT = 99;

// CR 732.2b: the responder's window as the engine publishes it. `breakpoint_ids` lists every
// boundary issued to this responder, whether or not the reducer would accept a Shorten there.
const respondWaitingFor: WaitingFor = {
  type: "RespondToPrecastCopyShortcut",
  data: { player: 0, epoch: EPOCH, breakpoint_ids: [BREAKPOINT], remaining_players: [] },
};

const accept = (epoch: number): GameAction => ({
  type: "PrecastCopyShortcut",
  data: { epoch, response: { type: "Accept" } },
});

const shorten = (epoch: number, breakpointId: number): GameAction => ({
  type: "PrecastCopyShortcut",
  data: { epoch, response: { type: "Shorten", data: { breakpoint_id: breakpointId } } },
});

// `legalActions` is ALWAYS written: `setGameStoreForTest` merges into a module-level store, so an
// unset list would leak a previous row's offer forward.
function seed(legalActions: GameAction[]) {
  const gameState = buildGameState({
    objects: {},
    priority_player: 0,
    waiting_for: respondWaitingFor,
  });
  setGameStoreForTest({
    gameState,
    waitingFor: respondWaitingFor,
    legalActions,
  });
}

describe("RespondToPrecastCopyShortcutModal", () => {
  beforeEach(() => {
    dispatchMock.mockReset();
    dispatchMock.mockResolvedValue(undefined);
  });

  afterEach(() => {
    cleanup();
  });

  // The public window issues a boundary, but the engine offers no Shorten there (the responder
  // has no legal action but the pass), so the modal shows none. A modal built from
  // `breakpoint_ids` would render the button and fail this row.
  it("renders only Accept when the engine offers no Shorten", () => {
    seed([accept(EPOCH)]);
    render(<RespondToPrecastCopyShortcutModal />);

    expect(screen.getByRole("button", { name: "Accept" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Stop at boundary/ })).toBeNull();
  });

  it("renders one Shorten per offered Shorten and dispatches that exact action", () => {
    seed([accept(EPOCH), shorten(EPOCH, BREAKPOINT)]);
    render(<RespondToPrecastCopyShortcutModal />);

    fireEvent.click(screen.getByRole("button", { name: `Stop at boundary ${BREAKPOINT}` }));
    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith(shorten(EPOCH, BREAKPOINT));
  });

  it("ignores an offered Shorten that belongs to a different epoch", () => {
    seed([accept(EPOCH), shorten(EPOCH + 1, BREAKPOINT)]);
    render(<RespondToPrecastCopyShortcutModal />);

    expect(screen.getByRole("button", { name: "Accept" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Stop at boundary/ })).toBeNull();
  });

  // The responder is never stranded: Accept dispatches from the live window's epoch even when no
  // legal actions are published.
  it("dispatches Accept from the live epoch with no legal actions published", () => {
    seed([]);
    render(<RespondToPrecastCopyShortcutModal />);

    fireEvent.click(screen.getByRole("button", { name: "Accept" }));
    expect(dispatchMock).toHaveBeenCalledWith(accept(EPOCH));
  });
});
