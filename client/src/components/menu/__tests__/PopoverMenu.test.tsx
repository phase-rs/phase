import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { act, useState, type ReactNode } from "react";

import { PopoverMenu } from "../PopoverMenu.tsx";
import { FolderActionsMenu } from "../FolderActionsMenu.tsx";
import { ConfirmDialog } from "../../ui/ConfirmDialog.tsx";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { holdsFullControl, usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";

const { dispatchActionMock } = vi.hoisted(() => ({ dispatchActionMock: vi.fn() }));
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

afterEach(() => {
  cleanup();
});

describe("PopoverMenu", () => {
  describe("keyboard boundary", () => {
    function KeyboardPopoverHarness({ variant = "dialog", ownsActivationKeys = false }: {
      variant?: "menu" | "dialog";
      ownsActivationKeys?: boolean;
    }) {
      useKeyboardShortcuts();
      return (
        <>
          <button type="button">Outside control</button>
          <PopoverMenu ariaLabel="Keyboard controls" variant={variant} ownsActivationKeys={ownsActivationKeys}>
            {(close) => (
              <>
                <details>
                  <summary>Saved variants</summary>
                  <p>First replacement, then second replacement</p>
                </details>
                <button type="button" onClick={close}>Close panel</button>
              </>
            )}
          </PopoverMenu>
        </>
      );
    }

    beforeEach(() => {
      dispatchActionMock.mockClear();
      useGameStore.getState().reset();
      act(() => {
        useUiStore.setState({ helpSheetOpen: false, flexEditMode: false, selectedCardIds: [10] });
      });
    });

    afterEach(() => {
      cleanup();
      useGameStore.getState().reset();
      act(() => useUiStore.setState({ selectedCardIds: [] }));
    });

    it.each(["Enter", " "])("blocks the active game shortcut for %j inside a dialog", (key) => {
      setGameStoreForTest({
        gameMode: "ai",
        gameState: gameStateFactory.priority().build(),
      });
      render(<KeyboardPopoverHarness />);

      // Paired control proves the real hook is active.
      fireEvent.keyDown(screen.getByRole("button", { name: "Outside control" }), { key });
      if (key === "Enter") {
        expect(dispatchActionMock).toHaveBeenCalledWith({
          type: "SetAutoPass",
          data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
        });
      } else {
        expect(dispatchActionMock).toHaveBeenCalledWith({ type: "PassPriority" });
      }
      dispatchActionMock.mockClear();

      fireEvent.click(screen.getByRole("button", { name: "Keyboard controls" }));
      const summary = screen.getByText("Saved variants");
      const button = screen.getByRole("button", { name: "Close panel" });
      for (const control of [summary, button]) {
        control.focus();
        const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
        fireEvent(control, event);
        expect(event.defaultPrevented).toBe(false);
      }

      expect(dispatchActionMock).not.toHaveBeenCalled();
      expect(screen.getByRole("dialog", { name: "Keyboard controls" })).toBeInTheDocument();
    });

    it.each(["Tab", "F"])("keeps %j local without preventing its default", (key) => {
      render(<KeyboardPopoverHarness />);
      fireEvent.click(screen.getByRole("button", { name: "Keyboard controls" }));
      const documentKeyDown = vi.fn();
      const windowKeyDown = vi.fn();
      document.addEventListener("keydown", documentKeyDown);
      window.addEventListener("keydown", windowKeyDown);
      try {
        const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
        fireEvent(screen.getByText("Saved variants"), event);

        expect(event.defaultPrevented).toBe(false);
        expect(documentKeyDown).not.toHaveBeenCalled();
        expect(windowKeyDown).not.toHaveBeenCalled();
        expect(holdsFullControl(usePreferencesStore.getState().priorityPassingMode)).toBe(false);
      } finally {
        document.removeEventListener("keydown", documentKeyDown);
        window.removeEventListener("keydown", windowKeyDown);
      }
    });

    it("closes on Escape from a dialog control and restores focus without canceling game input", () => {
      render(<KeyboardPopoverHarness />);
      const trigger = screen.getByRole("button", { name: "Keyboard controls" });
      fireEvent.click(trigger);
      const button = screen.getByRole("button", { name: "Close panel" });
      button.focus();

      fireEvent.keyDown(button, { key: "Escape" });

      expect(screen.queryByRole("dialog", { name: "Keyboard controls" })).not.toBeInTheDocument();
      expect(trigger).toHaveFocus();
      expect(useUiStore.getState().selectedCardIds).toEqual([10]);
      expect(dispatchActionMock).not.toHaveBeenCalled();
    });

    it("preserves game shortcut bubbling from the default menu variant", () => {
      setGameStoreForTest({
        gameMode: "ai",
        gameState: gameStateFactory.priority().build(),
      });
      render(<KeyboardPopoverHarness variant="menu" />);
      fireEvent.click(screen.getByRole("button", { name: "Keyboard controls" }));
      const button = screen.getByRole("button", { name: "Close panel" });

      fireEvent.keyDown(button, { key: "Enter" });
      fireEvent.keyDown(button, { key: " " });

      expect(dispatchActionMock).toHaveBeenCalledWith({
        type: "SetAutoPass",
        data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
      });
      expect(dispatchActionMock).toHaveBeenCalledWith({ type: "PassPriority" });
      expect(screen.getByRole("menu", { name: "Keyboard controls" })).toBeInTheDocument();
    });

    it("still lets the Escape that closes a menu without its own keys reach the game shortcuts", () => {
      setGameStoreForTest({
        gameMode: "ai",
        gameState: gameStateFactory.manaPayment(0).build(),
      });
      render(<KeyboardPopoverHarness variant="menu" />);
      fireEvent.click(screen.getByRole("button", { name: "Keyboard controls" }));

      fireEvent.keyDown(document.body, { key: "Escape", code: "Escape" });
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
      expect(dispatchActionMock).toHaveBeenCalledWith({ type: "CancelCast" });
    });

    it("keeps the repeats of an Escape held to close a menu out of the game shortcuts", () => {
      setGameStoreForTest({
        gameMode: "ai",
        gameState: gameStateFactory.manaPayment(0).build(),
      });
      render(<KeyboardPopoverHarness variant="menu" ownsActivationKeys />);
      fireEvent.click(screen.getByRole("button", { name: "Keyboard controls" }));
      expect(screen.getByRole("menu", { name: "Keyboard controls" })).toBeInTheDocument();

      fireEvent.keyDown(document.body, { key: "Escape", code: "Escape" });
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
      expect(dispatchActionMock).not.toHaveBeenCalled();

      fireEvent.keyDown(document.body, { key: "Escape", code: "Escape", repeat: true });
      expect(dispatchActionMock).not.toHaveBeenCalled();

      fireEvent.keyUp(document.body, { key: "Escape", code: "Escape" });
      fireEvent.keyDown(document.body, { key: "Escape", code: "Escape" });
      expect(dispatchActionMock).toHaveBeenCalledWith({ type: "CancelCast" });
    });

    it.each(["Enter", " "])("contains %j in an opted-in menu without preventing native activation", (key) => {
      setGameStoreForTest({ gameMode: "ai", gameState: gameStateFactory.priority().build() });
      render(<KeyboardPopoverHarness variant="menu" ownsActivationKeys />);
      fireEvent.keyDown(screen.getByRole("button", { name: "Outside control" }), { key });
      expect(dispatchActionMock).toHaveBeenCalledTimes(1);
      dispatchActionMock.mockClear();
      fireEvent.click(screen.getByRole("button", { name: "Keyboard controls" }));
      const button = screen.getByRole("button", { name: "Close panel" });
      button.focus();
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      fireEvent(button, event);
      expect(event.defaultPrevented).toBe(false);
      expect(dispatchActionMock).not.toHaveBeenCalled();
      fireEvent.click(button);
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    });
  });

  function openDialog() {
    render(
      <PopoverMenu ariaLabel="Layout" variant="dialog">
        {(close) => (
          <button type="button" onClick={close}>
            Sort by color
          </button>
        )}
      </PopoverMenu>,
    );

    const trigger = screen.getByRole("button", { name: "Layout" });
    fireEvent.click(trigger);
    return { dialog: screen.getByRole("dialog", { name: "Layout" }), trigger };
  }

  // The menu is portaled to the end of the page: content between its trigger and that point
  // (here a later control) took Tab from the trigger, and the menu was never reached.
  it("tab_from_an_open_menus_trigger_goes_to_its_first_option", () => {
    render(
      <>
        <PopoverMenu ariaLabel="Auto-pass" variant="menu">
          {(close) => (
            <>
              <button type="button" role="menuitem" onClick={close}>Only this one</button>
              <button type="button" role="menuitem" onClick={close}>All copies</button>
            </>
          )}
        </PopoverMenu>
        <button type="button">Later control</button>
      </>,
    );
    const trigger = screen.getByRole("button", { name: "Auto-pass" });
    fireEvent.click(trigger);
    act(() => trigger.focus());
    // Reach guard: the menu is open and the trigger, not an option, has focus.
    expect(screen.getByRole("menu", { name: "Auto-pass" })).toBeInTheDocument();
    expect(trigger).toHaveFocus();
    const event = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    act(() => { trigger.dispatchEvent(event); });
    expect(event.defaultPrevented).toBe(true);
    expect(screen.getByRole("menuitem", { name: "Only this one" })).toHaveFocus();
    // Shift+Tab and Tab with the menu shut keep their native order.
    const back = new KeyboardEvent("keydown", { key: "Tab", shiftKey: true, bubbles: true, cancelable: true });
    act(() => trigger.focus());
    act(() => { trigger.dispatchEvent(back); });
    expect(back.defaultPrevented).toBe(false);
    fireEvent.click(trigger);
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    const shut = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    act(() => { trigger.dispatchEvent(shut); });
    expect(shut.defaultPrevented).toBe(false);
  });

  describe("leaving an open menu by keyboard", () => {
    const tab = (from: HTMLElement, shiftKey = false) => {
      const event = new KeyboardEvent("keydown", { key: "Tab", shiftKey, bubbles: true, cancelable: true });
      act(() => { from.dispatchEvent(event); });
      return event;
    };
    const openMenu = (between: ReactNode = null, after: ReactNode = null) => {
      render(
        <>
          <button type="button">Before</button>
          <PopoverMenu ariaLabel="Auto-pass" variant="menu">
            {(close) => (
              <>
                <button type="button" role="menuitem" onClick={close}>Only this one</button>
                <button type="button" role="menuitem" onClick={close}>All copies</button>
              </>
            )}
          </PopoverMenu>
          {between}
          <button type="button">Later control</button>
          {after}
        </>,
      );
      const trigger = screen.getByRole("button", { name: "Auto-pass" });
      fireEvent.click(trigger);
      act(() => trigger.focus());
      tab(trigger);
      // Reach guard: focus is in the open menu.
      expect(screen.getByRole("menuitem", { name: "Only this one" })).toHaveFocus();
      return trigger;
    };

    it("tab_from_the_last_option_closes_the_menu_and_goes_on_from_its_trigger", () => {
      openMenu();
      const last = screen.getByRole("menuitem", { name: "All copies" });
      act(() => last.focus());
      expect(tab(last).defaultPrevented).toBe(true);
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Later control" })).toHaveFocus();
    });

    // Matt's fourth review F2: the menu's exit follows the shared tab-stop rules, so a control
    // only code can focus (tabIndex -1), which native Tab skips, is skipped here too.
    it("tab_from_the_last_option_skips_a_programmatic_only_button", () => {
      openMenu(<button type="button" tabIndex={-1}>Programmatic only</button>);
      const last = screen.getByRole("menuitem", { name: "All copies" });
      act(() => last.focus());
      expect(tab(last).defaultPrevented).toBe(true);
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Programmatic only" })).not.toHaveFocus();
      expect(screen.getByRole("button", { name: "Later control" })).toHaveFocus();
    });

    // Tab goes on in tab order, not document order: a positive tabIndex control later in the
    // page comes first in that order, so it is not the stop after the trigger.
    it("tab_from_the_last_option_goes_on_in_tab_order_past_a_positive_tabindex", () => {
      openMenu(null, <button type="button" tabIndex={1}>First stop</button>);
      const last = screen.getByRole("menuitem", { name: "All copies" });
      act(() => last.focus());
      expect(tab(last).defaultPrevented).toBe(true);
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Later control" })).toHaveFocus();
    });

    it("shift_tab_from_the_first_option_closes_the_menu_onto_its_trigger", () => {
      const trigger = openMenu();
      expect(tab(screen.getByRole("menuitem", { name: "Only this one" }), true).defaultPrevented).toBe(true);
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
      expect(trigger).toHaveFocus();
    });

    it("tab_between_options_keeps_the_menu_open", () => {
      openMenu();
      expect(tab(screen.getByRole("menuitem", { name: "Only this one" })).defaultPrevented).toBe(false);
      expect(screen.getByRole("menu")).toBeInTheDocument();
    });

    it("picking_an_option_by_keyboard_returns_focus_to_the_trigger", () => {
      const trigger = openMenu();
      fireEvent.click(screen.getByRole("menuitem", { name: "Only this one" }));
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
      expect(trigger).toHaveFocus();
    });
  });

  it("moves_focus_into_an_opt_in_dialog_on_open", () => {
    const { dialog } = openDialog();

    expect(dialog).toHaveFocus();
  });

  it("restores_trigger_focus_when_a_dialog_closes_with_escape", () => {
    const { trigger } = openDialog();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "Layout" })).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  it("restores_trigger_focus_when_a_dialog_closes_from_an_outside_pointer", () => {
    const { trigger } = openDialog();

    fireEvent.pointerDown(document.body);

    expect(screen.queryByRole("dialog", { name: "Layout" })).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  it("restores_trigger_focus_when_a_dialog_closes_from_its_trigger", () => {
    const { trigger } = openDialog();

    fireEvent.click(trigger);

    expect(screen.queryByRole("dialog", { name: "Layout" })).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  it("restores_trigger_focus_when_a_dialog_closes_from_a_sort_selection", () => {
    const { dialog, trigger } = openDialog();

    fireEvent.click(screen.getByRole("button", { name: "Sort by color" }));

    expect(dialog).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  // Sol, 2026-12-06 (sixth round): a host that goes inert or away must not drop the menu's focus
  // to the page. `returnFocus` takes it when the trigger cannot.
  describe("focus handback when the trigger cannot take focus", () => {
    function HostHarness({ inert = false, dismissed = false, mounted = true }: {
      inert?: boolean; dismissed?: boolean; mounted?: boolean;
    }) {
      return (
        <>
          <button type="button">Fallback target</button>
          <div inert={inert}>
            {mounted && (
              <PopoverMenu
                ariaLabel="Host menu"
                variant="dialog"
                dismissed={dismissed}
                returnFocus={() => screen.getByRole("button", { name: "Fallback target" }).focus()}
              >
                {(close) => <button type="button" onClick={close}>Done</button>}
              </PopoverMenu>
            )}
          </div>
        </>
      );
    }

    it("hands focus to the fallback when the dialog closes behind an inert trigger", () => {
      const { rerender } = render(<HostHarness />);
      fireEvent.click(screen.getByRole("button", { name: "Host menu" }));
      const done = screen.getByRole("button", { name: "Done" });
      done.focus();
      rerender(<HostHarness inert />);
      fireEvent.click(done);
      expect(screen.queryByRole("dialog", { name: "Host menu" })).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Fallback target" })).toHaveFocus();
    });

    it("closes when dismissed and hands its focus back", () => {
      const { rerender } = render(<HostHarness />);
      fireEvent.click(screen.getByRole("button", { name: "Host menu" }));
      expect(screen.getByRole("dialog", { name: "Host menu" })).toHaveFocus();
      rerender(<HostHarness inert dismissed />);
      expect(screen.queryByRole("dialog", { name: "Host menu" })).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Fallback target" })).toHaveFocus();
      // Dismissed, it stays closed.
      fireEvent.click(screen.getByRole("button", { name: "Host menu", hidden: true }));
      expect(screen.queryByRole("dialog", { name: "Host menu" })).not.toBeInTheDocument();
    });

    it("leaves focus where it is when dismissed while focus is elsewhere", () => {
      const { rerender } = render(<HostHarness />);
      fireEvent.click(screen.getByRole("button", { name: "Host menu" }));
      const outside = document.createElement("button");
      document.body.appendChild(outside);
      try {
        outside.focus();
        rerender(<HostHarness inert dismissed />);
        expect(screen.queryByRole("dialog", { name: "Host menu" })).not.toBeInTheDocument();
        expect(outside).toHaveFocus();
      } finally {
        outside.remove();
      }
    });

    it("hands focus to the fallback when it unmounts with focus inside", () => {
      const { rerender } = render(<HostHarness />);
      fireEvent.click(screen.getByRole("button", { name: "Host menu" }));
      screen.getByRole("button", { name: "Done" }).focus();
      rerender(<HostHarness mounted={false} />);
      expect(screen.queryByRole("dialog", { name: "Host menu" })).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Fallback target" })).toHaveFocus();
    });

    it.each([false, true])("hands focus to a replacement mounted in the same commit (prompt focused: %s)", (prompt) => {
      function Replacement({ replaced }: { replaced?: boolean }) {
        return replaced ? (
          <>
            <button type="button">Surviving control</button>
            {prompt && <button type="button" autoFocus>Prompt action</button>}
          </>
        ) : (
          <PopoverMenu
            ariaLabel="Leaving menu"
            variant="dialog"
            returnFocus={() => screen.queryByRole("button", { name: "Surviving control" })?.focus()}
          >
            {() => <button type="button">Menu action</button>}
          </PopoverMenu>
        );
      }

      const { rerender } = render(<Replacement />);
      fireEvent.click(screen.getByRole("button", { name: "Leaving menu" }));
      expect(screen.getByRole("dialog", { name: "Leaving menu" })).toHaveFocus();
      rerender(<Replacement replaced />);
      expect(screen.getByRole("button", { name: prompt ? "Prompt action" : "Surviving control" })).toHaveFocus();
    });
  });

  it("does not leak menu-item pointer/click events to the ancestor that rendered it", () => {
    // The menu portals to <body>, but React synthetic events bubble through the
    // *component* tree — so without sealing them, an interaction inside the menu
    // reaches the host's handlers (in the stack, a card's long-press →
    // card preview). This reproduces that leak path with spy handlers on the
    // ancestor that wraps the menu.
    const ancestorPointerDown = vi.fn();
    const ancestorClick = vi.fn();

    render(
      <div onPointerDown={ancestorPointerDown} onClick={ancestorClick}>
        <PopoverMenu ariaLabel="Actions">
          {(close) => (
            <button type="button" role="menuitem" onClick={() => close()}>
              Do the thing
            </button>
          )}
        </PopoverMenu>
      </div>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Actions" }));
    const item = screen.getByRole("menuitem", { name: "Do the thing" });

    fireEvent.pointerDown(item);
    fireEvent.click(item);

    // The item's own onClick ran (menu closed), but neither event reached the
    // ancestor — the whole pointer/click family is sealed at the menu panel.
    expect(ancestorPointerDown).not.toHaveBeenCalled();
    expect(ancestorClick).not.toHaveBeenCalled();
    expect(screen.queryByRole("menuitem", { name: "Do the thing" })).not.toBeInTheDocument();
  });

  it("preserves the folder trigger across a transient item and confirmation", async () => {
    function FolderDeleteHarness() {
      const [confirmOpen, setConfirmOpen] = useState(false);
      return (
        <>
          <FolderActionsMenu
            onRename={vi.fn()}
            onDelete={() => setConfirmOpen(true)}
          />
          <ConfirmDialog
            open={confirmOpen}
            title="Delete folder?"
            message="The decks will remain available."
            confirmLabel="Delete"
            onConfirm={vi.fn()}
            onCancel={() => setConfirmOpen(false)}
          />
        </>
      );
    }

    render(<FolderDeleteHarness />);
    const trigger = screen.getByRole("button", { name: "Folder options" });
    fireEvent.click(trigger);
    const deleteItem = screen.getByRole("menuitem", { name: "Delete" });
    deleteItem.focus();
    fireEvent.click(deleteItem);

    const confirmation = screen.getByRole("alertdialog", {
      name: "Delete folder?",
    });
    const cancel = within(confirmation).getByRole("button", { name: "Cancel" });
    await waitFor(() => expect(cancel).toHaveFocus());
    fireEvent.keyDown(cancel, { key: "Escape" });

    await waitFor(() =>
      expect(screen.queryByRole("alertdialog", { name: "Delete folder?" })).not.toBeInTheDocument(),
    );
    expect(trigger).toHaveFocus();
  });

  it("clamps_an_oversized_menu_to_viewport_edges_before_positioning_it", () => {
    const originalWidth = Object.getOwnPropertyDescriptor(window, "innerWidth");
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 120 });
    render(
      <PopoverMenu ariaLabel="Wide menu" menuWidthPx={224}>
        {() => <button type="button" role="menuitem">Action</button>}
      </PopoverMenu>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Wide menu" }));
    const menu = screen.getByRole("menu", { name: "Wide menu" });
    expect(menu).toHaveStyle({ left: "8px", width: "104px" });

    if (originalWidth === undefined) delete (window as { innerWidth?: number }).innerWidth;
    else Object.defineProperty(window, "innerWidth", originalWidth);
  });

  it.each([300, 700])("matches a scaled HUD trigger and clamps the panel in a %spx viewport", (width) => {
    const originalWidth = Object.getOwnPropertyDescriptor(window, "innerWidth");
    const originalHeight = Object.getOwnPropertyDescriptor(window, "innerHeight");
    Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 200 });
    const offset = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(28);
    const bounds = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(200, 100, 56, 56));
    try {
      render(
        <PopoverMenu ariaLabel="HUD modes" menuWidthPx={224} matchTriggerScale>
          {() => <button type="button" role="menuitem">Mode</button>}
        </PopoverMenu>,
      );
      fireEvent.click(screen.getByRole("button", { name: "HUD modes" }));
      expect(screen.getByRole("menu", { name: "HUD modes" })).toHaveStyle({
        left: "8px", width: `${Math.min(448, width - 16)}px`, bottom: "104px", maxHeight: "88px",
      });
      expect(screen.getByRole("menuitem").parentElement?.style.zoom).toBe("2");
    } finally {
      bounds.mockRestore();
      offset.mockRestore();
      if (originalWidth) Object.defineProperty(window, "innerWidth", originalWidth);
      else Reflect.deleteProperty(window, "innerWidth");
      if (originalHeight) Object.defineProperty(window, "innerHeight", originalHeight);
      else Reflect.deleteProperty(window, "innerHeight");
    }
  });

  it("leaves no copy of its items after close unless its host opts into the fade", () => {
    const originalGetComputedStyle = window.getComputedStyle.bind(window);
    const computed = vi.spyOn(window, "getComputedStyle").mockImplementation((element, pseudo) => {
      if (element === document.documentElement) {
        return { getPropertyValue: (name: string) => (name === "--menu-exit-ms" ? "150" : "") } as CSSStyleDeclaration;
      }
      return originalGetComputedStyle(element, pseudo);
    });
    const media = vi.spyOn(window, "matchMedia").mockImplementation((query) =>
      ({ matches: false, media: query }) as MediaQueryList,
    );
    try {
      render(
        <PopoverMenu ariaLabel="Deck actions">
          {(close) => (
            <button type="button" role="menuitem" onClick={close}>Archive deck</button>
          )}
        </PopoverMenu>,
      );
      fireEvent.click(screen.getByRole("button", { name: "Deck actions" }));
      expect(screen.getByRole("menuitem", { name: "Archive deck" })).toBeInTheDocument();

      fireEvent.click(screen.getByRole("menuitem", { name: "Archive deck" }));

      // The app's 150ms exit token is present, yet the shared default closes at once: no fading copy keeps live items.
      expect(document.querySelector("[data-popover-menu]")).toBeNull();
      expect(screen.queryByRole("menuitem", { name: "Archive deck", hidden: true })).not.toBeInTheDocument();
    } finally {
      computed.mockRestore();
      media.mockRestore();
    }
  });
});
