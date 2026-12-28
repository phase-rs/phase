import { act, createRef, useEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import { useKeyboardShortcuts } from "../useKeyboardShortcuts";
import { ChoiceModal } from "../../components/modal/ChoiceModal";
import { FocusScope } from "../../components/ui/FocusScope";
import { MenuSelect } from "../../components/ui/MenuSelect";
import { dispatchAction } from "../../game/dispatch";
import { useGameStore } from "../../stores/gameStore";
import { useUiStore } from "../../stores/uiStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { forgetPassPresses } from "../../game/passPressState";

// Each test starts with no press behind it.
afterEach(forgetPassPresses);

vi.mock("../../game/dispatch", async (importOriginal) => {
  const actual = await importOriginal<Record<string, unknown>>();
  return {
    ...actual,
    dispatchAction: vi.fn(),
  };
});

const SET_AUTO_PASS = {
  type: "SetAutoPass",
  data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
};

function KeyboardHarness() {
  useKeyboardShortcuts();
  return null;
}

function keydownOn(target: Element, key: string, init: KeyboardEventInit = {}): boolean {
  let notPrevented = true;
  act(() => {
    notPrevented = target.dispatchEvent(
      new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }),
    );
  });
  return notPrevented;
}

function keyupOn(target: Element, key: string, init: KeyboardEventInit = {}): boolean {
  let notPrevented = true;
  act(() => {
    notPrevented = target.dispatchEvent(
      new KeyboardEvent("keyup", { key, bubbles: true, cancelable: true, ...init }),
    );
  });
  return notPrevented;
}

function SelfRemovingButton({ label = "Open game log" }: { label?: string }) {
  const [present, setPresent] = useState(true);
  if (!present) return null;
  return (
    <button type="button" onClick={() => setPresent(false)}>
      {label}
    </button>
  );
}

function Drawer() {
  const closeRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    closeRef.current?.focus();
  }, []);
  return (
    <div>
      <button ref={closeRef} type="button">Close creatures drawer</button>
    </div>
  );
}

function ScopedDialog({
  initialFocusRef,
  onCancel,
  children,
}: {
  initialFocusRef?: RefObject<HTMLElement | null>;
  onCancel: () => void;
  children: ReactNode | ((controls: { close: () => void; onCancel: () => void }) => ReactNode);
}) {
  const [open, setOpen] = useState(false);
  const overlayRef = useRef<HTMLDivElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  return (
    <>
      <KeyboardHarness />
      <button type="button" onClick={() => setOpen(true)}>Open dialog</button>
      <FocusScope
        active={open}
        containerRef={dialogRef}
        ownerRef={overlayRef}
        initialFocusRef={initialFocusRef}
        onEscape={() => setOpen(false)}
      >
        {({ onKeyDown }) =>
          open ? (
            <div ref={overlayRef} onKeyDown={onKeyDown}>
              <div ref={dialogRef} role="alertdialog" aria-label="Confirm" tabIndex={-1}>
                {typeof children === "function"
                  ? children({ close: () => setOpen(false), onCancel })
                  : children}
              </div>
            </div>
          ) : null
        }
      </FocusScope>
    </>
  );
}

function SettingsDialog() {
  const [open, setOpen] = useState(false);
  const [background, setBackground] = useState("default");
  const overlayRef = useRef<HTMLDivElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  return (
    <>
      <KeyboardHarness />
      <button type="button" onClick={() => setOpen(true)}>Open settings</button>
      <FocusScope
        active={open}
        containerRef={dialogRef}
        ownerRef={overlayRef}
        onEscape={() => setOpen(false)}
      >
        {({ onKeyDown }) =>
          open ? (
            <div ref={overlayRef} onKeyDown={onKeyDown}>
              <div ref={dialogRef} role="dialog" aria-label="Settings" tabIndex={-1}>
                <MenuSelect
                  ariaLabel="Board Background"
                  label={background}
                  selectedValue={background}
                  items={[
                    { value: "default", label: "Default" },
                    { value: "dark", label: "Dark" },
                  ]}
                  onSelect={setBackground}
                  menuLayout="dropdown"
                />
              </div>
            </div>
          ) : null
        }
      </FocusScope>
    </>
  );
}

function seedPriorityState() {
  const gameState = buildGameState();
  act(() => {
    useUiStore.setState({
      pendingAbilityChoice: null,
      abilityChoicePeeked: false,
      helpSheetOpen: false,
      flexEditMode: false,
    });
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
    useGameStore.setState({
      gameState,
      waitingFor: gameState.waiting_for,
      stateHistory: [],
    });
  });
}

async function expectEnterAndSpaceStillPass(target: Element) {
  vi.mocked(dispatchAction).mockClear();
  // Default-prevented and still sending the game action, same as today.
  expect(keydownOn(target, "Enter")).toBe(false);
  await vi.waitFor(() => expect(dispatchAction).toHaveBeenCalledWith(SET_AUTO_PASS));

  vi.mocked(dispatchAction).mockClear();
  expect(keydownOn(target, " ")).toBe(false);
  expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });
}

beforeEach(() => {
  vi.mocked(dispatchAction).mockReset();
  vi.mocked(dispatchAction).mockResolvedValue(undefined as never);
  seedPriorityState();
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

describe("Enter and Space on keyboard-focused controls", () => {
  it("leaves Enter and Space to a keyboard-focused button", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });
    await user.tab();
    expect(document.activeElement).toBe(button);

    expect(keydownOn(button, "Enter")).toBe(true);
    expect(keydownOn(button, " ")).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("leaves Enter and Space to a keyboard-focused role=button element", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <div role="button" tabIndex={0}>Open log</div>
      </>,
    );
    const control = view.getByRole("button", { name: "Open log" });
    await user.tab();
    expect(document.activeElement).toBe(control);

    expect(keydownOn(control, "Enter")).toBe(true);
    expect(keydownOn(control, " ")).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("leaves Enter to a keyboard-focused link and makes Space pass priority", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <a href="#log">Open log</a>
      </>,
    );
    const link = view.getByRole("link", { name: "Open log" });
    await user.tab();
    expect(document.activeElement).toBe(link);

    expect(keydownOn(link, "Enter")).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();

    expect(keydownOn(link, " ")).toBe(false);
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });
  });

  it("does not turn keyboard mode on when Tab moves focus inside a dialog", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
        <div role="dialog" aria-label="Help">
          <input aria-label="Search" />
          <button type="button">Close help</button>
        </div>
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });
    await user.click(button);
    expect(document.activeElement).toBe(button);

    await user.tab();
    expect(document.activeElement).toBe(view.getByRole("textbox", { name: "Search" }));

    view.rerender(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
      </>,
    );
    let time = 1000;
    const now = vi.spyOn(performance, "now").mockImplementation(() => time);
    time = 1200;
    act(() => {
      button.focus();
    });
    now.mockRestore();
    expect(document.activeElement).toBe(button);

    await expectEnterAndSpaceStillPass(button);
  });

  it("does not turn keyboard mode on when Tab moves focus inside an alertdialog", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
        <div role="alertdialog" aria-label="Concede">
          <input aria-label="Confirm" />
          <button type="button">Cancel</button>
        </div>
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });
    await user.click(button);
    expect(document.activeElement).toBe(button);

    await user.tab();
    expect(document.activeElement).toBe(view.getByRole("textbox", { name: "Confirm" }));

    view.rerender(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
      </>,
    );
    let time = 1000;
    const now = vi.spyOn(performance, "now").mockImplementation(() => time);
    time = 1200;
    act(() => {
      button.focus();
    });
    now.mockRestore();
    expect(document.activeElement).toBe(button);

    await expectEnterAndSpaceStillPass(button);
  });

  it("keeps Enter then Space on the same keyboard-focused button", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });
    await user.tab();
    expect(document.activeElement).toBe(button);

    expect(keydownOn(button, "Enter")).toBe(true);
    expect(keydownOn(button, " ")).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("counts Shift+Tab navigation as keyboard focus", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">First</button>
        <button type="button">Second</button>
      </>,
    );
    const first = view.getByRole("button", { name: "First" });
    const second = view.getByRole("button", { name: "Second" });
    await user.click(second);
    expect(document.activeElement).toBe(second);

    await user.keyboard("{Shift>}{Tab}{/Shift}");
    expect(document.activeElement).toBe(first);

    expect(keydownOn(first, "Enter")).toBe(true);
    expect(keydownOn(first, " ")).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("counts arrow-key navigation as keyboard focus", () => {
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">First</button>
        <button type="button">Second</button>
      </>,
    );
    const first = view.getByRole("button", { name: "First" });
    const second = view.getByRole("button", { name: "Second" });
    act(() => first.focus());

    act(() => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }),
      );
      second.focus();
    });
    expect(document.activeElement).toBe(second);

    expect(keydownOn(second, "Enter")).toBe(true);
    expect(keydownOn(second, " ")).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("does not treat an arrow key in a text field as keyboard navigation", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
        <input aria-label="Search" />
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });
    const input = view.getByRole("textbox", { name: "Search" });
    await user.click(button);
    await user.click(input);
    expect(document.activeElement).toBe(input);

    // Caret movement; no keyup yet.
    keydownOn(input, "ArrowLeft");
    act(() => {
      button.focus();
    });
    expect(document.activeElement).toBe(button);

    await expectEnterAndSpaceStillPass(button);
  });

  it("keeps a held Enter inert across a window blur until it is released", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });
    await user.tab();
    expect(document.activeElement).toBe(button);

    // Press left held on the control, so the code is remembered.
    expect(keydownOn(button, "Enter")).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();

    act(() => {
      window.dispatchEvent(new Event("blur"));
    });

    // The blur may have lost the keyup; the still-held key's repeat stays inert.
    expect(keydownOn(button, "Enter", { repeat: true })).toBe(false);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("does not let a held game Enter activate a button reached by Tab", async () => {
    const user = userEvent.setup();
    const firstClick = vi.fn();
    const secondClick = vi.fn();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button" onClick={firstClick}>First</button>
        <button type="button" onClick={secondClick}>Second</button>
      </>,
    );
    const first = view.getByRole("button", { name: "First" });
    const second = view.getByRole("button", { name: "Second" });
    await user.click(first);
    expect(document.activeElement).toBe(first);
    expect(firstClick).toHaveBeenCalledTimes(1);
    firstClick.mockClear();

    // A pointer-focused button leaves Enter to the game, as on main.
    expect(keydownOn(first, "Enter")).toBe(false);
    await vi.waitFor(() => expect(dispatchAction).toHaveBeenCalledWith(SET_AUTO_PASS));
    expect(firstClick).not.toHaveBeenCalled();

    // Tab moves focus (and keyboard mode) onto the next button while Enter is
    // still held: its repeat must not press the button it did not start on.
    await user.tab();
    expect(document.activeElement).toBe(second);
    vi.mocked(dispatchAction).mockClear();
    expect(keydownOn(second, "Enter", { repeat: true })).toBe(false);
    expect(secondClick).not.toHaveBeenCalled();
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("keeps a game-held Space Tabbed onto a button from it", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">First</button>
        <button type="button">Second</button>
      </>,
    );
    const first = view.getByRole("button", { name: "First" });
    const second = view.getByRole("button", { name: "Second" });
    await user.click(first);
    expect(document.activeElement).toBe(first);

    // Pointer focus leaves Space to the game: the game claims it and passes priority.
    expect(keydownOn(first, " ", { code: "Space" })).toBe(false);
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });

    // Tab moves focus (and keyboard mode) onto the next button while Space is
    // still held: its repeat must not click the button or reach its handlers.
    await user.tab();
    expect(document.activeElement).toBe(second);
    vi.mocked(dispatchAction).mockClear();
    let sawRepeat = false;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.repeat) sawRepeat = true;
    };
    second.addEventListener("keydown", onKeyDown);
    expect(keydownOn(second, " ", { code: "Space", repeat: true })).toBe(false);
    second.removeEventListener("keydown", onKeyDown);
    expect(sawRepeat).toBe(false);
    expect(keyupOn(second, " ", { code: "Space" })).toBe(false);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("swallows a held Space, until its keyup, on a control Tabbed to from another control", async () => {
    const user = userEvent.setup();
    const firstClick = vi.fn();
    const secondClick = vi.fn();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button" onClick={firstClick}>Pass priority</button>
        <button type="button" onClick={secondClick}>End turn</button>
      </>,
    );
    const first = view.getByRole("button", { name: "Pass priority" });
    const second = view.getByRole("button", { name: "End turn" });
    await user.tab();
    expect(document.activeElement).toBe(first);

    // Space is claimed by the first control, then Tab moves focus to the second
    // while the key is still held.
    expect(keydownOn(first, " ", { code: "Space" })).toBe(true);
    await user.tab();
    expect(document.activeElement).toBe(second);

    let sawRepeat = false;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.repeat) sawRepeat = true;
    };
    second.addEventListener("keydown", onKeyDown);
    const repeatAllowed = keydownOn(second, " ", { code: "Space", repeat: true });
    second.removeEventListener("keydown", onKeyDown);
    expect(repeatAllowed).toBe(false);
    expect(sawRepeat).toBe(false);

    // A default-prevented keydown cancels the browser's keyup activation.
    const releaseAllowed = keyupOn(second, " ", { code: "Space" });
    if (repeatAllowed && releaseAllowed) {
      act(() => {
        second.click();
      });
    }
    expect(releaseAllowed).toBe(false);
    expect(firstClick).not.toHaveBeenCalled();
    expect(secondClick).not.toHaveBeenCalled();
    expect(dispatchAction).not.toHaveBeenCalled();
    // The next press is a fresh one.
    expect(keydownOn(second, " ", { code: "Space" })).toBe(true);
  });

  it("leaves a held Space repeat on the control that claimed it unprevented", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });
    await user.tab();
    expect(document.activeElement).toBe(button);

    expect(keydownOn(button, " ", { code: "Space" })).toBe(true);
    expect(keydownOn(button, " ", { code: "Space", repeat: true })).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();
    keyupOn(button, " ", { code: "Space" });
  });

  it("lets a held Space repeat reach a ChoiceModal row so its release cannot choose", async () => {
    const user = userEvent.setup();
    const onChoose = vi.fn();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Background</button>
      </>,
    );
    await user.tab();
    expect(document.activeElement).toBe(view.getByRole("button", { name: "Background" }));

    // The chooser opened while keyboard mode was on; focus lands on its row.
    view.rerender(
      <>
        <KeyboardHarness />
        <button type="button">Background</button>
        <ChoiceModal
          title="Kick this spell?"
          suppressHeldKeyRepeat
          options={[{ id: "Accept", label: "Kick this spell" }]}
          onChoose={onChoose}
        />
      </>,
    );
    const row = view.getByRole("button", { name: "Kick this spell" });
    act(() => {
      row.focus();
    });

    expect(keydownOn(row, " ", { code: "Space" })).toBe(true);
    let sawRepeat = false;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.repeat) sawRepeat = true;
    };
    row.addEventListener("keydown", onKeyDown);
    keydownOn(row, " ", { code: "Space", repeat: true });
    row.removeEventListener("keydown", onKeyDown);

    // The component's own held-key guard cancels the Space release click; the
    // browser would emit the click only when the keyup is not prevented.
    const releaseAllowed = keyupOn(row, " ", { code: "Space" });
    if (releaseAllowed) {
      act(() => {
        row.click();
      });
    }
    expect(sawRepeat).toBe(true);
    expect(releaseAllowed).toBe(false);
    expect(onChoose).not.toHaveBeenCalled();
  });

  it("keeps a held claimed Space from passing priority after a pointer click", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });
    await user.tab();
    expect(document.activeElement).toBe(button);

    // Space is claimed by the keyboard-focused control.
    expect(keydownOn(button, " ", { code: "Space" })).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();

    // The pointer press leaves keyboard mode while Space is still held.
    await user.click(button);
    expect(document.activeElement).toBe(button);

    vi.mocked(dispatchAction).mockClear();
    keydownOn(button, " ", { code: "Space", repeat: true });
    expect(dispatchAction).not.toHaveBeenCalled();
    keyupOn(button, " ", { code: "Space" });
  });

  it("keeps a held Enter inert across a pointer press until keyup", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });
    await user.tab();
    expect(document.activeElement).toBe(button);

    // Press left held on the control, so the code is remembered.
    expect(keydownOn(button, "Enter")).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();

    await user.click(button);
    expect(document.activeElement).toBe(button);

    // The pointer turned keyboard mode off, but the key is still held.
    expect(keydownOn(button, "Enter", { repeat: true })).toBe(false);
    expect(dispatchAction).not.toHaveBeenCalled();

    keyupOn(button, "Enter");
    expect(keydownOn(button, "Enter")).toBe(false);
    await vi.waitFor(() => expect(dispatchAction).toHaveBeenCalledWith(SET_AUTO_PASS));
  });

  it("keeps Enter held on a FocusScope opener from activating the dialog it opens", async () => {
    const user = userEvent.setup();
    const cancelRef = createRef<HTMLButtonElement>();
    const onCancel = vi.fn();
    const view = render(
      <ScopedDialog
        initialFocusRef={cancelRef}
        onCancel={onCancel}
      >
        {({ close }) => (
          <>
            <button
              ref={cancelRef}
              type="button"
              onClick={() => {
                onCancel();
                close();
              }}
            >
              Cancel
            </button>
            <button type="button">Confirm</button>
          </>
        )}
      </ScopedDialog>,
    );
    const opener = view.getByRole("button", { name: "Open dialog" });
    await user.tab();
    expect(document.activeElement).toBe(opener);

    await user.keyboard("{Enter>}");
    const cancel = view.getByRole("button", { name: "Cancel" });
    await vi.waitFor(() => expect(cancel).toHaveFocus());

    // Auto-repeats while the key is down must not reach the dialog's Cancel.
    expect(keydownOn(document.activeElement!, "Enter", { repeat: true })).toBe(false);
    expect(keydownOn(document.activeElement!, "Enter", { repeat: true })).toBe(false);
    expect(onCancel).not.toHaveBeenCalled();
    expect(view.getAllByRole("alertdialog")).toHaveLength(1);

    await user.keyboard("{/Enter}");
    await user.keyboard("{Enter}");
    await vi.waitFor(() => expect(view.queryByRole("alertdialog")).toBeNull());
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  it("keeps Enter and Space passing after closing a FocusScope dialog over a MenuSelect list", async () => {
    const user = userEvent.setup();
    const view = render(<SettingsDialog />);
    const opener = view.getByRole("button", { name: "Open settings" });
    await user.click(opener);

    const trigger = view.getByRole("button", { name: "Board Background" });
    await user.click(trigger);
    await view.findByRole("listbox", { name: "Board Background" });
    const first = view.getByRole("option", { name: "Default" });
    const second = view.getByRole("option", { name: "Dark" });
    expect(first).toHaveFocus();

    keydownOn(first, "ArrowDown");
    expect(second).toHaveFocus();

    keydownOn(document.activeElement!, "Escape");
    await vi.waitFor(() => expect(view.queryByRole("listbox")).toBeNull());
    await vi.waitFor(() => expect(trigger).toHaveFocus());

    keydownOn(trigger, "Escape");
    await vi.waitFor(() => expect(view.queryByRole("dialog")).toBeNull());
    expect(opener).toHaveFocus();

    await expectEnterAndSpaceStillPass(opener);
  });

  it("keeps Enter and Space passing after a dialog closes while an arrow key is held", async () => {
    const user = userEvent.setup();
    const cancelRef = createRef<HTMLButtonElement>();
    const onCancel = vi.fn();
    const view = render(
      <ScopedDialog initialFocusRef={cancelRef} onCancel={onCancel}>
        {({ close }) => (
          <button
            ref={cancelRef}
            type="button"
            onClick={() => {
              onCancel();
              close();
            }}
          >
            Cancel
          </button>
        )}
      </ScopedDialog>,
    );
    const opener = view.getByRole("button", { name: "Open dialog" });
    await user.click(opener);
    const cancel = view.getByRole("button", { name: "Cancel" });
    await vi.waitFor(() => expect(cancel).toHaveFocus());

    // Arrow key held inside the dialog (no keyup).
    keydownOn(cancel, "ArrowLeft");
    keydownOn(cancel, "Escape");
    await vi.waitFor(() => expect(view.queryByRole("alertdialog")).toBeNull());
    await vi.waitFor(() => expect(opener).toHaveFocus());

    await expectEnterAndSpaceStillPass(opener);
  });

  it("keeps the keyboard mode across a scripted blur and refocus of the same button", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });
    await user.tab();
    expect(document.activeElement).toBe(button);

    // The scripted refocus lands after the keyboard-navigation grace window.
    let time = 1000;
    const now = vi.spyOn(performance, "now").mockImplementation(() => time);
    time = 1200;
    act(() => {
      button.blur();
      button.focus();
    });
    now.mockRestore();
    expect(document.activeElement).toBe(button);

    expect(keydownOn(button, "Enter")).toBe(true);
    expect(keydownOn(button, " ")).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("keeps Enter left to a drawer control focused by script after the drawer button activates", async () => {
    const user = userEvent.setup();
    function DrawerHarness() {
      const [open, setOpen] = useState(false);
      return (
        <>
          <KeyboardHarness />
          <button type="button" onClick={() => setOpen(true)}>Open creatures drawer</button>
          {open && <Drawer />}
        </>
      );
    }
    const view = render(<DrawerHarness />);
    const opener = view.getByRole("button", { name: "Open creatures drawer" });
    await user.tab();
    expect(document.activeElement).toBe(opener);

    await user.keyboard("{Enter}");
    const close = view.getByRole("button", { name: "Close creatures drawer" });
    expect(document.activeElement).toBe(close);
    expect(dispatchAction).not.toHaveBeenCalled();

    expect(keydownOn(close, "Enter")).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("ignores held Enter repeats after the keyboard-focused control unmounts", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <SelfRemovingButton />
        <button type="button">Other control</button>
      </>,
    );
    const button = view.getByRole("button", { name: "Open game log" });
    const other = view.getByRole("button", { name: "Other control" });
    await user.tab();
    expect(document.activeElement).toBe(button);

    expect(keydownOn(button, "Enter")).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();
    act(() => {
      button.click();
    });
    expect(view.queryByRole("button", { name: "Open game log" })).toBeNull();

    act(() => {
      other.focus();
    });
    expect(document.activeElement).toBe(other);
    expect(keydownOn(other, "Enter", { repeat: true })).toBe(false);
    expect(dispatchAction).not.toHaveBeenCalled();

    expect(keydownOn(document.body, "Enter", { repeat: true })).toBe(false);
    expect(dispatchAction).not.toHaveBeenCalled();

    keyupOn(document.body, "Enter");
    expect(keydownOn(document.body, "Enter")).toBe(false);
    await vi.waitFor(() => expect(dispatchAction).toHaveBeenCalledWith(SET_AUTO_PASS));
  });

  it("keeps an unreleased activation key inert after another control claims and releases a different key", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <SelfRemovingButton label="Control A" />
        <SelfRemovingButton label="Control B" />
      </>,
    );
    const controlA = view.getByRole("button", { name: "Control A" });
    const controlB = view.getByRole("button", { name: "Control B" });
    await user.tab();
    expect(document.activeElement).toBe(controlA);

    expect(keydownOn(controlA, "Enter")).toBe(true);
    act(() => {
      controlA.click();
    });
    expect(view.queryByRole("button", { name: "Control A" })).toBeNull();

    await user.tab();
    expect(document.activeElement).toBe(controlB);
    expect(keydownOn(controlB, " ")).toBe(true);
    keyupOn(controlB, " ");

    expect(keydownOn(document.body, "Enter", { repeat: true })).toBe(false);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("drops held arrow navigation when the pointer clicks a button", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });

    act(() => {
      document.body.dispatchEvent(
        new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true, cancelable: true }),
      );
    });
    await user.click(button);
    expect(document.activeElement).toBe(button);

    await expectEnterAndSpaceStillPass(button);
  });

  it("does not reopen the navigation grace window on keyup after a pointer click", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });

    act(() => {
      document.body.dispatchEvent(
        new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true, cancelable: true }),
      );
    });
    await user.click(button);
    expect(document.activeElement).toBe(button);

    let time = 1000;
    const now = vi.spyOn(performance, "now").mockImplementation(() => time);
    act(() => {
      document.body.dispatchEvent(
        new KeyboardEvent("keyup", { key: "ArrowLeft", bubbles: true, cancelable: true }),
      );
    });
    time = 1050;
    act(() => {
      button.blur();
      button.focus();
    });
    now.mockRestore();
    expect(document.activeElement).toBe(button);

    await expectEnterAndSpaceStillPass(button);
  });

  it("counts a scripted focus within the grace window after a navigation key as keyboard focus", () => {
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">First</button>
      </>,
    );
    const button = view.getByRole("button", { name: "First" });
    let time = 1000;
    const now = vi.spyOn(performance, "now").mockImplementation(() => time);

    act(() => {
      document.body.dispatchEvent(
        new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }),
      );
    });
    act(() => {
      document.body.dispatchEvent(
        new KeyboardEvent("keyup", { key: "ArrowRight", bubbles: true, cancelable: true }),
      );
    });
    time = 1050;
    act(() => {
      button.focus();
    });
    now.mockRestore();

    expect(keydownOn(button, "Enter")).toBe(true);
    expect(keydownOn(button, " ")).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();
  });

  it("stops counting scripted focus as keyboard focus after the grace window", () => {
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">First</button>
      </>,
    );
    const button = view.getByRole("button", { name: "First" });
    let time = 1000;
    const now = vi.spyOn(performance, "now").mockImplementation(() => time);

    act(() => {
      document.body.dispatchEvent(
        new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }),
      );
    });
    act(() => {
      document.body.dispatchEvent(
        new KeyboardEvent("keyup", { key: "ArrowRight", bubbles: true, cancelable: true }),
      );
    });
    time = 1200;
    act(() => {
      button.focus();
    });
    now.mockRestore();

    expect(keydownOn(button, "Enter")).toBe(false);
    expect(dispatchAction).toHaveBeenCalledWith(SET_AUTO_PASS);

    vi.mocked(dispatchAction).mockClear();
    expect(keydownOn(button, " ")).toBe(false);
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });
  });

  it("keeps keyboard focus memory across a window blur", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });
    await user.tab();
    expect(document.activeElement).toBe(button);

    act(() => {
      window.dispatchEvent(new Event("blur"));
    });

    // Returning to the window re-fires focusin on the same button.
    act(() => {
      button.blur();
      button.focus();
    });

    expect(keydownOn(button, "Enter")).toBe(true);
    expect(keydownOn(button, " ")).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();
  });
});

describe("after a pointer click focus stays on the button but Enter and Space still pass", () => {
  it("Enter sends the end-turn auto-pass and Space passes priority", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });
    await user.click(button);
    expect(document.activeElement).toBe(button);

    await expectEnterAndSpaceStillPass(button);
  });

  it("passes every press after a mouse click, including the first", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
      </>,
    );
    const button = view.getByRole("button", { name: "Open creatures drawer" });
    await user.click(button);
    expect(document.activeElement).toBe(button);

    vi.mocked(dispatchAction).mockClear();
    expect(keydownOn(button, "Enter")).toBe(false);
    await vi.waitFor(() => expect(dispatchAction).toHaveBeenCalledWith(SET_AUTO_PASS));

    vi.mocked(dispatchAction).mockClear();
    expect(keydownOn(button, " ")).toBe(false);
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });

    // Later than a double press would be.
    forgetPassPresses();
    vi.mocked(dispatchAction).mockClear();
    expect(keydownOn(button, " ")).toBe(false);
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });
  });

  it("passes after clicking another button following keyboard focus", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">First</button>
        <button type="button">Second</button>
      </>,
    );
    const first = view.getByRole("button", { name: "First" });
    const second = view.getByRole("button", { name: "Second" });
    await user.tab();
    expect(document.activeElement).toBe(first);

    await user.click(second);
    expect(document.activeElement).toBe(second);

    await expectEnterAndSpaceStillPass(second);
  });

  it("passes on the body after a keyboard Tab followed by a pointer click on a non-interactive area", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <button type="button">Open creatures drawer</button>
        <div data-testid="board">Board</div>
      </>,
    );
    await user.tab();
    expect(document.activeElement).toBe(view.getByRole("button", { name: "Open creatures drawer" }));

    await user.click(view.getByTestId("board"));

    await expectEnterAndSpaceStillPass(document.body);
  });
});

describe("Enter and Space when focus is not on a button", () => {
  it("still pass with focus on document.body", async () => {
    render(<KeyboardHarness />);

    await expectEnterAndSpaceStillPass(document.body);
  });

  it("still pass with focus on a plain div", async () => {
    render(<KeyboardHarness />);
    const div = document.body.appendChild(document.createElement("div"));

    await expectEnterAndSpaceStillPass(div);
  });

  it("still pass with focus on a card-like <div tabindex=0>", async () => {
    const user = userEvent.setup();
    const view = render(
      <>
        <KeyboardHarness />
        <div tabIndex={0} data-testid="card">Card</div>
      </>,
    );
    const card = view.getByTestId("card");
    await user.click(card);
    expect(document.activeElement).toBe(card);

    await expectEnterAndSpaceStillPass(card);
  });
});
