import { act, cleanup, fireEvent, render, screen, waitForElementToBeRemoved } from "@testing-library/react";
import { AnimatePresence } from "framer-motion";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { DialogShell } from "../DialogShell.tsx";
import { PromptDialogCtx } from "../dialogPeekContext.ts";
import { HelpSheet } from "../../help/HelpSheet.tsx";
import { PopoverMenu } from "../../menu/PopoverMenu.tsx";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildPriorityWaitingFor } from "../../../test/factories/gameStateFactory.ts";

/**
 * Matt's review of PR #12123 (F4) found the Escape keydown listener gated
 * only on `onClose`, so a departing dialog kept answering Escape during its
 * exit and could invoke `onClose` a second time. Spying on window listener
 * add/remove counts doesn't establish that: a cleanup that removes the wrong
 * callback, or an unrelated keydown listener elsewhere, would pass those
 * counts too. This drives a real `AnimatePresence` lifecycle and counts the
 * actual `onClose` invocations across presence, exit and re-presentation.
 */
function Harness({ onClose }: { onClose: () => void }) {
  const [open, setOpen] = useState(true);
  return (
    <>
      <button onClick={() => setOpen(true)}>reopen</button>
      <AnimatePresence>
        {open && (
          <DialogShell
            key="harness-dialog"
            title="Choose a mode"
            onClose={() => {
              onClose();
              setOpen(false);
            }}
          >
            Choices
          </DialogShell>
        )}
      </AnimatePresence>
    </>
  );
}

describe("DialogShell Escape gating", () => {
  afterEach(() => cleanup());

  it("stops answering Escape once exit starts, and resumes after re-presentation", async () => {
    const onClose = vi.fn();
    const { getByRole } = render(<Harness onClose={onClose} />);
    const dialog = getByRole("dialog", { name: "Choose a mode" });

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);

    // Still mounted mid-exit (AnimatePresence keeps the departing node
    // around for its exit animation): a second Escape here must not reach
    // this now-retired shell's onClose a second time.
    expect(dialog).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);

    await waitForElementToBeRemoved(dialog);

    // Re-presented after a full exit: Escape must work again exactly once.
    fireEvent.click(getByRole("button", { name: "reopen" }));
    const secondDialog = getByRole("dialog", { name: "Choose a mode" });
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(2);

    // toBeInTheDocument, not queryByRole: once exit starts this dialog's
    // ancestor gets aria-hidden (DialogShell.tsx), which drops it from the
    // default accessible-tree query immediately, well before it actually
    // leaves the DOM. vi.waitFor (not waitForElementToBeRemoved) tolerates
    // the node already being gone by the time this line runs.
    await vi.waitFor(() => expect(secondDialog).not.toBeInTheDocument());
  });
});

/**
 * The Help sheet sits above a cast prompt (DialogShell). Both dismiss on
 * Escape; the whole hook is mounted too, as in GamePage, so the game shortcut
 * handler's press-claiming behaviour is part of the path. Real keydowns target
 * the page body, where window capture always precedes window bubble no matter
 * which of the two layers registered its listener first.
 */
function LayeredEscapeHarness({ cancelCast }: { cancelCast: () => void }) {
  useKeyboardShortcuts();
  const [promptOpen, setPromptOpen] = useState(false);
  return (
    <>
      <HelpSheet />
      <button type="button" onClick={() => setPromptOpen(true)}>Open prompt</button>
      {promptOpen && (
        <DialogShell
          title="Choose how to pay"
          onClose={() => {
            cancelCast();
            setPromptOpen(false);
          }}
        >
          <button type="button">Kick this spell</button>
        </DialogShell>
      )}
    </>
  );
}

describe("DialogShell and HelpSheet Escape layering", () => {
  beforeEach(() => {
    useUiStore.setState({ helpSheetOpen: false, selectedCardIds: [] });
  });

  afterEach(() => {
    cleanup();
    useUiStore.setState({ helpSheetOpen: false, selectedCardIds: [] });
  });

  it.each(["prompt mounted before Help", "Help mounted before prompt"] as const)(
    "Help claims a press over the prompt (%s), and the repeat cancels nothing",
    (order) => {
      const cancelCast = vi.fn();
      const helpFirst = order === "Help mounted before prompt";
      act(() => {
        useUiStore.setState({ helpSheetOpen: helpFirst });
      });
      render(<LayeredEscapeHarness cancelCast={cancelCast} />);

      if (helpFirst) {
        expect(screen.getByRole("dialog", { name: "Help & Shortcuts" })).toBeInTheDocument();
      } else {
        fireEvent.click(screen.getByRole("button", { name: "Open prompt" }));
        expect(screen.getByRole("dialog", { name: "Choose how to pay" })).toBeInTheDocument();
        act(() => {
          useUiStore.setState({ helpSheetOpen: true });
        });
      }
      if (helpFirst) {
        fireEvent.click(screen.getByRole("button", { name: "Open prompt" }));
      }
      expect(screen.getByRole("dialog", { name: "Choose how to pay" })).toBeInTheDocument();
      expect(screen.getByRole("dialog", { name: "Help & Shortcuts" })).toBeInTheDocument();

      fireEvent.keyDown(document.body, { key: "Escape", code: "Escape" });

      expect(useUiStore.getState().helpSheetOpen).toBe(false);
      expect(cancelCast).not.toHaveBeenCalled();
      expect(screen.getByRole("dialog", { name: "Choose how to pay" })).toBeInTheDocument();

      // Still held: the auto-repeat belongs to the Help press, not a new one.
      fireEvent.keyDown(document.body, { key: "Escape", code: "Escape", repeat: true });
      expect(cancelCast).not.toHaveBeenCalled();
      expect(screen.getByRole("dialog", { name: "Choose how to pay" })).toBeInTheDocument();

      // A fresh press after release closes the prompt and cancels the cast.
      fireEvent.keyUp(document.body, { key: "Escape", code: "Escape" });
      fireEvent.keyDown(document.body, { key: "Escape", code: "Escape" });
      expect(cancelCast).toHaveBeenCalledTimes(1);
      expect(screen.queryByRole("dialog", { name: "Choose how to pay" })).not.toBeInTheDocument();
    },
  );
});

describe("HelpSheet over a dialog whose answer is in flight", () => {
  afterEach(() => {
    cleanup();
    useGameStore.setState({ waitingFor: null });
    useUiStore.setState({ helpSheetOpen: false, answeredPrompt: null });
  });

  it("closes Help with one press, and the answered dialog takes none", () => {
    const waitingFor = buildPriorityWaitingFor();
    const cancelCast = vi.fn();
    render(<PromptDialogCtx.Provider value><LayeredEscapeHarness cancelCast={cancelCast} /></PromptDialogCtx.Provider>);
    fireEvent.click(screen.getByRole("button", { name: "Open prompt" }));
    act(() => {
      useGameStore.setState({ waitingFor });
      useUiStore.setState({ helpSheetOpen: true, answeredPrompt: waitingFor });
    });
    const press = () => {
      fireEvent.keyDown(document.body, { key: "Escape", code: "Escape" });
      fireEvent.keyUp(document.body, { key: "Escape", code: "Escape" });
    };

    press();
    expect(useUiStore.getState().helpSheetOpen).toBe(false);
    expect(cancelCast).not.toHaveBeenCalled();

    press();
    expect(cancelCast).not.toHaveBeenCalled();

    // The answer was refused or the next board landed: the dialog answers again.
    act(() => useUiStore.setState({ answeredPrompt: null }));
    press();
    expect(cancelCast).toHaveBeenCalledTimes(1);
  });
});

// The other direction: something above Help answers first, as it does without this
// change; Help claims nothing for itself.
describe("a game menu above HelpSheet above a prompt", () => {
  afterEach(() => {
    cleanup();
    useUiStore.setState({ helpSheetOpen: false, selectedCardIds: [] });
  });

  it("closes one layer per press: the menu, then Help, then the prompt", () => {
    const cancelCast = vi.fn();
    render(
      <>
        <LayeredEscapeHarness cancelCast={cancelCast} />
        <PopoverMenu ariaLabel="Priority control" ownsActivationKeys>
          {() => <button type="button" role="menuitem">Full control</button>}
        </PopoverMenu>
      </>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Open prompt" }));
    act(() => {
      useUiStore.setState({ helpSheetOpen: true });
    });
    fireEvent.click(screen.getByRole("button", { name: "Priority control" }));
    const press = () => {
      fireEvent.keyDown(document.body, { key: "Escape", code: "Escape" });
      fireEvent.keyUp(document.body, { key: "Escape", code: "Escape" });
    };

    press();
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(useUiStore.getState().helpSheetOpen).toBe(true);
    expect(cancelCast).not.toHaveBeenCalled();

    press();
    expect(useUiStore.getState().helpSheetOpen).toBe(false);
    expect(cancelCast).not.toHaveBeenCalled();

    press();
    expect(cancelCast).toHaveBeenCalledTimes(1);
  });
});
