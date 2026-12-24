import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent, WaitingFor } from "../../../adapter/types.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { ScryModal } from "../cardChoice/libraryModals.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

const SET_AUTO_PASS: GameAction = {
  type: "SetAutoPass",
  data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
};

function KeyboardHarness() {
  useKeyboardShortcuts();
  return <button type="button">Outside shortcuts</button>;
}

// Store fixture and mocked dispatch: the real global shortcut hook beside the
// real Scry prompt (a ChoiceOverlay consumer), with no live engine.
describe("ChoiceOverlay global activation boundary", () => {
  const legacyDispatch = vi.fn<(action: GameAction) => Promise<GameEvent[]>>();
  let restoreEnvironment: () => void;

  beforeEach(() => {
    const game = useGameStore.getState();
    const multiplayer = useMultiplayerStore.getState();
    const preferences = usePreferencesStore.getState();
    const ui = useUiStore.getState();
    const storage = ["phase-preferences", "phase-multiplayer"].map((key) => [key, localStorage.getItem(key)] as const);
    restoreEnvironment = () => {
      useGameStore.setState(game, true);
      useMultiplayerStore.setState(multiplayer, true);
      usePreferencesStore.setState(preferences, true);
      useUiStore.setState(ui, true);
      for (const [key, value] of storage) {
        if (value === null) localStorage.removeItem(key);
        else localStorage.setItem(key, value);
      }
    };
    dispatchActionMock.mockReset().mockResolvedValue(undefined);
    legacyDispatch.mockReset().mockResolvedValue([]);
  });

  afterEach(() => {
    cleanup();
    restoreEnvironment();
    vi.clearAllMocks();
  });

  function mountScry(autoPass = false) {
    const waitingFor: WaitingFor = { type: "ScryChoice", data: { player: 0, cards: [41] } };
    const card = gameObjectFactory.withId(41).named("Scried card").ownedBy(0).inLibrary().build();
    const gameState = gameStateFactory
      .withPlayers({ id: 0, library: [41] }, 1)
      .withObjects(card)
      .waitingFor(waitingFor)
      .build({
        auto_pass: autoPass ? { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } : {},
      });
    setGameStoreForTest({ gameState, gameMode: "ai", dispatch: legacyDispatch });
    act(() => {
      useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
      useUiStore.setState({ helpSheetOpen: false, flexEditMode: false });
    });
    render(<>
      <KeyboardHarness />
      <ScryModal data={waitingFor.data} />
    </>);
  }

  it("exposes the prompt as a dialog named by its title", () => {
    mountScry();
    const dialog = screen.getByRole("dialog", { name: "Scry" });
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Top" }));
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
  });

  it.each([
    { key: "{Enter}", autoPass: false },
    { key: "{Enter}", autoPass: true },
    { key: " ", autoPass: false },
  ])("activates the focused Top/Bottom toggle on $key with auto-pass=$autoPass", async ({ key, autoPass }) => {
    const user = userEvent.setup();
    mountScry(autoPass);

    const toggle = screen.getByRole("button", { name: "Top" });
    toggle.focus();
    expect(toggle).toHaveFocus();

    await user.keyboard(key);

    expect(screen.getByRole("button", { name: "Bottom" })).toHaveFocus();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(legacyDispatch).not.toHaveBeenCalled();
  });

  // The overlay takes no focus from outside it, so while it is up (or peeked aside) a key
  // pressed with focus outside it still reaches the game's shortcuts.
  it.each(["button", "body"])("keeps Enter's auto-pass toggle for focus on the outside %s", (target) => {
    mountScry();
    const outside = target === "body" ? document.body : screen.getByRole("button", { name: "Outside shortcuts" });
    if (target === "button") outside.focus();

    fireEvent.keyDown(outside, { key: "Enter" });

    expect(dispatchActionMock.mock.calls).toEqual([[SET_AUTO_PASS]]);
    expect(screen.getByRole("button", { name: "Top" })).toBeInTheDocument();
  });
});
