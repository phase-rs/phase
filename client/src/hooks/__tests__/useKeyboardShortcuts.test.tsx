import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render } from "@testing-library/react";

import { keepActivationKeysLocal, useKeyboardShortcuts } from "../useKeyboardShortcuts";
import { dispatchAction, undoLastAction } from "../../game/dispatch";
import { useGameStore } from "../../stores/gameStore";
import { useUiStore } from "../../stores/uiStore";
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

    expect(dispatch).toHaveBeenCalledWith({ type: "CancelCast" });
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
