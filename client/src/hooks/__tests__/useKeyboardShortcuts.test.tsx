import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render } from "@testing-library/react";

import { keepActivationKeysLocal, useKeyboardShortcuts } from "../useKeyboardShortcuts";
import { dispatchAction, undoLastAction } from "../../game/dispatch";
import { useGameStore } from "../../stores/gameStore";
import { useUiStore } from "../../stores/uiStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import {
  buildGameState,
  buildManaPaymentWaitingFor,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  buildTriggerTargetSelectionWaitingFor,
} from "../../test/factories/gameStateFactory";
import type { GameAction, GameEvent } from "../../adapter/types";

vi.mock("../../game/dispatch", async (importOriginal) => {
  const actual = await importOriginal<Record<string, unknown>>();
  return {
    ...actual,
    undoLastAction: vi.fn(),
    // Real behaviour, observable: the shortcuts act through this seam.
    dispatchAction: vi.fn(actual.dispatchAction as never),
  };
});

function KeyboardHarness() {
  useKeyboardShortcuts();
  return null;
}

function ClickModeHarness({ sandboxToolsAvailable }: { sandboxToolsAvailable?: boolean }) {
  useKeyboardShortcuts({ sandboxToolsAvailable });
  return null;
}

function seedClickModeCase() {
  const gameState = buildGameState();
  act(() => {
    useUiStore.setState({
      debugInteractionMode: false,
      debugContextMenu: null,
      helpSheetOpen: false,
    });
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      dispatch: vi.fn().mockResolvedValue([]),
      stateHistory: [],
    });
  });
}

function pressKey(init: KeyboardEventInit) {
  act(() => {
    window.dispatchEvent(new KeyboardEvent("keydown", init));
  });
}

describe("useKeyboardShortcuts", () => {
  beforeEach(() => {
    act(() => {
      useUiStore.setState({ selectedCardIds: [10, 20] });
    });
  });

  afterEach(() => {
    cleanup();
    useUiStore.setState({ helpSheetOpen: false });
  });

  it("escape skips an optional trigger target through the engine action", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = buildGameState({
      waiting_for: buildTriggerTargetSelectionWaitingFor({
        data: {
          player: 0,
          target_slots: [buildTargetSelectionSlot({ optional: true })],
          target_constraints: [],
          selection: buildTargetSelectionProgress(),
        },
      }),
    });

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
        stateHistory: [],
      });
    });

    render(<KeyboardHarness />);

    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    });

    expect(dispatch).toHaveBeenCalledWith({
      type: "ChooseTarget",
      data: { target: null },
    });
  });

  it("escape clears card-selection state when no engine targeting step is active", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = buildGameState();

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
        stateHistory: [],
      });
    });

    render(<KeyboardHarness />);

    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    });

    expect(useUiStore.getState().selectedCardIds).toEqual([]);
  });

  it("escape cancels mana payment through the engine action", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = buildGameState({
      waiting_for: buildManaPaymentWaitingFor(),
    });
    vi.mocked(dispatchAction).mockClear();
    vi.mocked(dispatchAction).mockResolvedValueOnce(undefined as never);

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
        stateHistory: [],
      });
    });

    render(<KeyboardHarness />);

    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    });

    expect(dispatchAction).toHaveBeenCalledWith({ type: "CancelCast" });
    expect(dispatch).not.toHaveBeenCalledWith({ type: "CancelCast" });
  });

  it("escape does not cancel a committed mana payment", () => {
    const dispatch = vi.fn().mockResolvedValue([]);
    const gameState = buildGameState({
      allows_cancel_cast: false,
      waiting_for: buildManaPaymentWaitingFor(),
    });
    vi.mocked(dispatchAction).mockClear();

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch,
        stateHistory: [],
      });
    });

    render(<KeyboardHarness />);

    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    });

    expect(dispatchAction).not.toHaveBeenCalledWith({ type: "CancelCast" });
    // Reach guard: the shortcut handler ran and fell through to card-selection clearing.
    expect(useUiStore.getState().selectedCardIds).toEqual([]);
  });

  it("t dispatches the engine-authored mana-payment shortcut actions serially", async () => {
    let resolveFirst!: (events: GameEvent[]) => void;
    const firstDispatch = new Promise<GameEvent[]>(resolve => {
      resolveFirst = resolve;
    });
    const dispatch = vi
      .fn()
      .mockImplementationOnce(() => firstDispatch)
      .mockResolvedValueOnce([]);
    const gameState = buildGameState({
      waiting_for: buildManaPaymentWaitingFor(),
    });
    const shortcutActions: GameAction[] = [17, 23].map((objectId) => ({
      type: "TapLandForMana",
      data: {
        selection: {
          source: { object_id: objectId, incarnation: 1 },
          ability_index: null,
          mana_type: "Green",
          output: { type: "Concrete", data: "Green" },
          atomic_combination: null,
          restrictions: [],
          penalty: "None",
          taps_for_mana: [],
        },
      },
    }));

    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        legalActions: [{ type: "PassPriority" }],
        manaPaymentShortcutActions: shortcutActions,
        dispatch,
        stateHistory: [],
      });
    });

    render(<KeyboardHarness />);

    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "T" }));
    });

    expect(dispatch).toHaveBeenCalledTimes(1);
    expect(dispatch).toHaveBeenNthCalledWith(1, shortcutActions[0]);

    await act(async () => {
      resolveFirst([]);
      await firstDispatch;
    });

    expect(dispatch).toHaveBeenCalledTimes(2);
    expect(dispatch).toHaveBeenNthCalledWith(2, shortcutActions[1]);
  });

  describe("t mana-payment shortcut against a moving offer", () => {
    const tapLand = (objectId: number): GameAction => ({
      type: "TapLandForMana",
      data: {
        selection: {
          source: { object_id: objectId, incarnation: 1 },
          ability_index: null,
          mana_type: "Green",
          output: { type: "Concrete", data: "Green" },
          atomic_combination: null,
          restrictions: [],
          penalty: "None",
          taps_for_mana: [],
        },
      },
    });

    function seedPayment(dispatch: ReturnType<typeof vi.fn>, offered: GameAction[]) {
      const gameState = buildGameState({ waiting_for: buildManaPaymentWaitingFor() });
      act(() => {
        useGameStore.setState({
          gameState,
          waitingFor: gameState.waiting_for,
          manaPaymentShortcutActions: offered,
          dispatch: dispatch as never,
          stateHistory: [],
          pendingUndoId: null,
        });
      });
    }

    it("ignores a second press while the first run is still paying", async () => {
      let resolveFirst!: (events: GameEvent[]) => void;
      const firstDispatch = new Promise<GameEvent[]>(resolve => { resolveFirst = resolve; });
      const dispatch = vi.fn().mockImplementationOnce(() => firstDispatch).mockResolvedValue([]);
      const offered = [tapLand(17), tapLand(23)];
      seedPayment(dispatch, offered);
      render(<KeyboardHarness />);

      pressKey({ key: "T" });
      pressKey({ key: "T" });
      expect(dispatch).toHaveBeenCalledTimes(1);

      await act(async () => {
        resolveFirst([]);
        await firstDispatch;
      });
      expect(dispatch.mock.calls).toEqual([[offered[0]], [offered[1]]]);
    });

    it("stops paying with an action the engine no longer offers", async () => {
      let resolveFirst!: (events: GameEvent[]) => void;
      const firstDispatch = new Promise<GameEvent[]>(resolve => { resolveFirst = resolve; });
      const dispatch = vi.fn().mockImplementationOnce(() => firstDispatch).mockResolvedValue([]);
      const offered = [tapLand(17), tapLand(23)];
      seedPayment(dispatch, offered);
      render(<KeyboardHarness />);

      pressKey({ key: "T" });
      expect(dispatch).toHaveBeenCalledTimes(1);
      // The first payment moves the offer on: the second land is gone.
      act(() => useGameStore.setState({ manaPaymentShortcutActions: [offered[0]] }));
      await act(async () => {
        resolveFirst([]);
        await firstDispatch;
      });
      expect(dispatch).toHaveBeenCalledTimes(1);
    });

    it("stops when the game session was replaced during the run", async () => {
      let resolveFirst!: (events: GameEvent[]) => void;
      const firstDispatch = new Promise<GameEvent[]>(resolve => { resolveFirst = resolve; });
      const dispatch = vi.fn().mockImplementationOnce(() => firstDispatch).mockResolvedValue([]);
      seedPayment(dispatch, [tapLand(17), tapLand(23)]);
      render(<KeyboardHarness />);

      pressKey({ key: "T" });
      act(() => useGameStore.setState({
        gameSessionGeneration: useGameStore.getState().gameSessionGeneration + 1,
      }));
      await act(async () => {
        resolveFirst([]);
        await firstDispatch;
      });
      expect(dispatch).toHaveBeenCalledTimes(1);
    });
  });

  it("k toggles click mode when sandbox tools are available", () => {
    seedClickModeCase();
    render(<ClickModeHarness sandboxToolsAvailable />);

    pressKey({ key: "k" });
    expect(useUiStore.getState().debugInteractionMode).toBe(true);

    pressKey({ key: "K" });
    expect(useUiStore.getState().debugInteractionMode).toBe(false);

    act(() => {
      useUiStore.setState({
        debugInteractionMode: false,
        debugContextMenu: { objectId: 1, x: 0, y: 0, surface: "game" },
      });
    });
    pressKey({ key: "k" });
    expect(useUiStore.getState().debugInteractionMode).toBe(true);
    expect(useUiStore.getState().debugContextMenu).toBeNull();
  });

  it("k is inert when sandbox tools are unavailable", () => {
    seedClickModeCase();
    render(<KeyboardHarness />);

    pressKey({ key: "k" });
    expect(useUiStore.getState().debugInteractionMode).toBe(false);

    // Reach guard: the same listener handles "?" — dispatched last so the open
    // help sheet cannot short-circuit the "k" above.
    pressKey({ key: "?" });
    expect(useUiStore.getState().helpSheetOpen).toBe(true);
  });

  it("k ignores Ctrl, Meta and Alt", () => {
    seedClickModeCase();
    render(<ClickModeHarness sandboxToolsAvailable />);

    pressKey({ key: "k", ctrlKey: true });
    expect(useUiStore.getState().debugInteractionMode).toBe(false);
    pressKey({ key: "k", metaKey: true });
    expect(useUiStore.getState().debugInteractionMode).toBe(false);
    pressKey({ key: "k", altKey: true });
    expect(useUiStore.getState().debugInteractionMode).toBe(false);

    // Reach guard: plain K in the same harness toggles the mode.
    pressKey({ key: "k" });
    expect(useUiStore.getState().debugInteractionMode).toBe(true);
  });
});

describe("useKeyboardShortcuts while an ability chooser is pending", () => {
  afterEach(() => {
    cleanup();
    act(() => useUiStore.setState({ pendingAbilityChoice: null }));
  });

  function keydownOn(target: HTMLElement, key: string): boolean {
    let notPrevented = true;
    act(() => {
      notPrevented = target.dispatchEvent(
        new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }),
      );
    });
    return notPrevented;
  }

  function mountOutsideControls(withChooser = true) {
    const gameState = buildGameState();
    vi.mocked(dispatchAction).mockClear();
    act(() => {
      useGameStore.setState({
        gameState,
        waitingFor: gameState.waiting_for,
        dispatch: vi.fn().mockResolvedValue([]),
        stateHistory: [],
      });
      useUiStore.setState({
        pendingAbilityChoice: withChooser ? { objectId: 1, actions: [] } : null,
      });
    });
    render(<KeyboardHarness />);
    const board = document.body.appendChild(document.createElement("div"));
    const restoreTab = document.body.appendChild(document.createElement("button"));
    restoreTab.setAttribute("data-peek-restore", "");
    const search = document.body.appendChild(document.createElement("input"));
    return { board, restoreTab, search };
  }

  it("sends no game action for Enter and Space aimed at the board behind the chooser", () => {
    const { board } = mountOutsideControls();
    // Default-prevented (so no focused control activates natively) and no
    // action sent; the no-chooser control below prevents default too but does
    // send, so each assertion alone can fail.
    expect(keydownOn(board, "Enter")).toBe(false);
    expect(keydownOn(board, " ")).toBe(false);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  // Control: the same keys with no chooser do act (auto-pass and pass priority),
  // and default-prevent too, so the check above cannot rest on default-prevention.
  it("sends the game action for Enter and Space on the board when no chooser is open", () => {
    const { board } = mountOutsideControls(false);
    // This test has no engine behind it: only the call is observed.
    vi.mocked(dispatchAction).mockResolvedValueOnce(undefined as never).mockResolvedValueOnce(undefined as never);
    expect(keydownOn(board, "Enter")).toBe(false);
    expect(dispatchAction).toHaveBeenCalledWith({
      type: "SetAutoPass",
      data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
    });
    vi.mocked(dispatchAction).mockClear();
    expect(keydownOn(board, " ")).toBe(false);
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });
  });

  it("leaves Enter and Space to the peek restore tab so it works from the keyboard", () => {
    const { restoreTab } = mountOutsideControls();
    expect(keydownOn(restoreTab, "Enter")).toBe(true);
    expect(keydownOn(restoreTab, " ")).toBe(true);
  });

  it("leaves Enter and Space to another dialog's controls over the visible chooser", () => {
    mountOutsideControls();
    const other = document.body.appendChild(document.createElement("div"));
    other.setAttribute("role", "dialog");
    const button = other.appendChild(document.createElement("button"));
    expect(keydownOn(button, "Enter")).toBe(true);
    expect(keydownOn(button, " ")).toBe(true);
  });

  it("leaves Enter and Space to a text field outside the chooser", () => {
    const { search } = mountOutsideControls();
    expect(keydownOn(search, " ")).toBe(true);
    expect(keydownOn(search, "Enter")).toBe(true);
  });

  describe("with the chooser peeked away", () => {
    function peekChooser(peeked: boolean) {
      act(() => useUiStore.setState({ abilityChoicePeeked: peeked }));
    }

    afterEach(() => {
      act(() => useUiStore.setState({ abilityChoicePeeked: false }));
      vi.mocked(undoLastAction).mockClear();
    });

    function mountDismiss() {
      const gameState = buildGameState();
      act(() => {
        useGameStore.setState({
          gameState,
          waitingFor: gameState.waiting_for,
          dispatch: vi.fn().mockResolvedValue([]),
          stateHistory: [],
        });
        useUiStore.setState({ pendingAbilityChoice: { objectId: 1, actions: [] } });
      });
      // The restored-automation notice's Dismiss: a plain button, not in a
      // dialog, that keeps Enter/Space local with the shared handler.
      const view = render(
        <>
          <KeyboardHarness />
          <button type="button" onKeyDown={keepActivationKeysLocal}>Dismiss</button>
        </>,
      );
      return view.getByRole("button", { name: "Dismiss" });
    }

    it("leaves Enter and Space on the visible page's controls to them", () => {
      const dismiss = mountDismiss();
      peekChooser(true);
      expect(keydownOn(dismiss, "Enter")).toBe(true);
      expect(keydownOn(dismiss, " ")).toBe(true);
    });

    it("still cancels them on that control while the chooser is in front", () => {
      const dismiss = mountDismiss();
      peekChooser(false);
      expect(keydownOn(dismiss, "Enter")).toBe(false);
      expect(keydownOn(dismiss, " ")).toBe(false);
    });

    function dialogWithButton(trapped: boolean) {
      const dialog = document.body.appendChild(document.createElement("div"));
      dialog.setAttribute("role", "dialog");
      if (trapped) dialog.setAttribute("data-trapped-dialog", "");
      // Stand-in for the dialog's focus scope, which owns bubbling keys.
      dialog.addEventListener("keydown", (event) => event.stopPropagation());
      return dialog.appendChild(document.createElement("button"));
    }

    it("does not undo on Z typed in another dialog (Preferences) over a peeked chooser", () => {
      mountDismiss();
      peekChooser(true);
      keydownOn(dialogWithButton(false), "z");
      expect(undoLastAction).not.toHaveBeenCalled();
    });

    it("still undoes on Z typed in the visible chooser", () => {
      mountDismiss();
      peekChooser(false);
      keydownOn(dialogWithButton(true), "z");
      expect(undoLastAction).toHaveBeenCalledTimes(1);
    });
  });
});

describe("useKeyboardShortcuts F (priority mode)", () => {
  beforeEach(() => {
    act(() => usePreferencesStore.setState({ priorityPassingMode: "Standard" }));
  });
  afterEach(() => {
    cleanup();
    act(() => usePreferencesStore.setState({ priorityPassingMode: "Standard" }));
  });

  it("flips the one persisted mode between Standard and Full Control", () => {
    render(<KeyboardHarness />);
    pressKey({ key: "f" });
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("FullControl");
    pressKey({ key: "F" });
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
  });

  it("enters Full Control from every other selected mode", () => {
    render(<KeyboardHarness />);
    act(() => usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" }));
    pressKey({ key: "f" });
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("FullControl");
  });

  it("ends a live engine Auto-pass for Full Control, though Full Control is already saved", () => {
    const previousGameState = useGameStore.getState().gameState;
    act(() => {
      usePreferencesStore.setState({ priorityPassingMode: "FullControl" });
      useGameStore.setState({
        gameState: buildGameState({ priority_passing_modes: { 0: "AutoPass" } }),
      });
    });
    render(<KeyboardHarness />);

    pressKey({ key: "f" });

    expect(usePreferencesStore.getState().priorityPassingMode).toBe("FullControl");
    expect(useGameStore.getState().priorityModeRequest).toMatchObject({
      mode: "FullControl",
      sent: false,
    });
    act(() => useGameStore.setState({ gameState: previousGameState, priorityModeRequest: null }));
  });

  it.each([
    ["a spectate-mode game", () => useGameStore.setState({ gameMode: "spectate" })],
    ["a spectating seat", () => useMultiplayerStore.setState({ isSpectator: true })],
  ])("leaves the saved mode and browser storage alone in %s", (_label, becomeSpectator) => {
    act(() => usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" }));
    const stored = localStorage.getItem("phase-preferences");
    act(() => becomeSpectator());
    render(<KeyboardHarness />);
    pressKey({ key: "f" });
    pressKey({ key: "F" });
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("SkipLowUseWindows");
    expect(localStorage.getItem("phase-preferences")).toBe(stored);
    act(() => {
      useGameStore.setState({ gameMode: null });
      useMultiplayerStore.setState({ isSpectator: false });
    });
  });

  it("does not flip the mode while typing in a field", () => {
    render(<KeyboardHarness />);
    const input = document.body.appendChild(document.createElement("input"));
    act(() => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "f", bubbles: true }));
    });
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
    input.remove();
  });
});
