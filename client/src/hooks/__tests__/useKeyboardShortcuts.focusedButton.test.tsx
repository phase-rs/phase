import { act, useEffect, useRef, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import { useKeyboardShortcuts } from "../useKeyboardShortcuts";
import { dispatchAction } from "../../game/dispatch";
import { useGameStore } from "../../stores/gameStore";
import { useUiStore } from "../../stores/uiStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { buildGameState } from "../../test/factories/gameStateFactory";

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

function keyupOn(target: Element, key: string): void {
  act(() => {
    target.dispatchEvent(new KeyboardEvent("keyup", { key, bubbles: true, cancelable: true }));
  });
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
      dispatch: vi.fn().mockResolvedValue([]),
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

  it("ends held-key memory on a pointer press", async () => {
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

    expect(keydownOn(button, "Enter", { repeat: true })).toBe(false);
    await vi.waitFor(() => expect(dispatchAction).toHaveBeenCalledWith(SET_AUTO_PASS));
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
