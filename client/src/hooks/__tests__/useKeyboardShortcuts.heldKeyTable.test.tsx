import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { keepActivationKeysLocal, useKeyboardShortcuts } from "../useKeyboardShortcuts";
import { ChoiceModal } from "../../components/modal/ChoiceModal";
import { dispatchAction } from "../../game/dispatch";
import { dispatchPassTurn } from "../../game/passTurnRequest";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { passTurnEnvelopes } from "../../test/factories/passTurnEnvelopes";
import { forgetPassPresses } from "../../game/passPressState";

// Each test starts with no press behind it.
afterEach(forgetPassPresses);

vi.mock("../../game/dispatch", async (importOriginal) => ({
  ...(await importOriginal<Record<string, unknown>>()),
  dispatchAction: vi.fn(),
}));
vi.mock("../../game/passTurnRequest", () => ({ dispatchPassTurn: vi.fn() }));

/**
 * A held Enter or Space, begun in one place and carried by focus to another.
 *
 * Where it begins decides who took the press: the game (the board, or a button
 * focused by the mouse) or a control (a keyboard-focused button, a dialog, the
 * drawer backdrop, a choice row, a control with its own key handler).
 */
const ORIGINS = ["board", "button", "dialog button", "backdrop", "choice row", "custom handler"] as const;
const DESTINATIONS = ["button", "custom handler", "text field", "checkbox", "board"] as const;
type Origin = (typeof ORIGINS)[number];
type Mode = "mouse" | "keyboard";

function gameTakes(origin: Origin, mode: Mode): boolean {
  return origin === "board" || (origin === "button" && mode === "mouse");
}

function Harness() {
  useKeyboardShortcuts();
  return null;
}

/** The shape of the opponent Kick control: a span that acts on keydown itself. */
function CustomKeyControl({ name, onPress }: { name: string; onPress: () => void }) {
  return (
    <span
      role="button"
      tabIndex={0}
      aria-label={name}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.stopPropagation();
          e.preventDefault();
          onPress();
        }
      }}
    />
  );
}

function Origins({ origin }: { origin: Origin | null }) {
  switch (origin) {
    case "button":
      return <button type="button">Origin</button>;
    case "dialog button":
      return (
        <div role="dialog">
          <button type="button">Origin</button>
        </div>
      );
    case "backdrop":
      return <button type="button" onKeyDown={keepActivationKeysLocal}>Origin</button>;
    case "choice row":
      return (
        <ChoiceModal
          title="Kick this spell?"
          suppressHeldKeyRepeat
          options={[{ id: "Accept", label: "Origin" }]}
          onChoose={() => {}}
        />
      );
    case "custom handler":
      return <CustomKeyControl name="Origin" onPress={() => {}} />;
    default:
      return null;
  }
}

function Scene({ origin, onPress }: { origin: Origin | null; onPress: () => void }) {
  return (
    <>
      <Harness />
      <Origins origin={origin} />
      <button type="button" onClick={onPress}>Destination button</button>
      <CustomKeyControl name="Destination custom" onPress={onPress} />
      <input type="text" aria-label="Destination text" />
      <input type="checkbox" aria-label="Destination checkbox" onClick={onPress} />
    </>
  );
}

/** Keydown on the focused element; false when the default was prevented. */
function press(key: string, repeat: boolean): { allowed: boolean; event: KeyboardEvent } {
  const target = document.activeElement ?? document.body;
  const event = new KeyboardEvent("keydown", {
    key,
    code: key === " " ? "Space" : "Enter",
    repeat,
    bubbles: true,
    cancelable: true,
  });
  let allowed = true;
  act(() => {
    allowed = target.dispatchEvent(event);
  });
  return { allowed, event };
}

function release(key: string): boolean {
  let allowed = true;
  act(() => {
    allowed = fireEvent.keyUp(document.activeElement ?? document.body, {
      key,
      code: key === " " ? "Space" : "Enter",
    });
  });
  return allowed;
}

/** Focus `element` as Tab would (keyboard mode), or as a click would. */
function focusBy(mode: Mode, element: HTMLElement) {
  if (mode === "mouse") {
    fireEvent.pointerDown(element);
    act(() => element.focus());
  } else {
    fireEvent.keyDown(document.body, { key: "Tab" });
    act(() => element.focus());
    fireEvent.keyUp(element, { key: "Tab" });
  }
}

const gameActions = () => vi.mocked(dispatchAction).mock.calls.length + vi.mocked(dispatchPassTurn).mock.calls.length;

describe("a held Enter or Space carried from one control to another", () => {
  beforeEach(() => {
    const state = buildGameState();
    useGameStore.setState({ gameState: state, waitingFor: state.waiting_for, gameMode: "ai", viewerInteraction: null });
    useUiStore.setState({ helpSheetOpen: false, pendingAbilityChoice: null });
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
  });

  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  const rows = ORIGINS.flatMap((origin) =>
    (["mouse", "keyboard"] as const).flatMap((mode) =>
      (["Enter", " "] as const).flatMap((key) =>
        DESTINATIONS.flatMap((destination) =>
          // Focus is moved there by Tab, or handed back by a closing dialog.
          (["Tab", "restore"] as const).map((arrival) => ({ origin, mode, key, destination, arrival, name: key === " " ? "Space" : key })),
        ),
      ),
    ),
  );

  it.each(rows)("$name from $origin ($mode) to $destination ($arrival) acts at most once", ({ origin, mode, key, destination, arrival }) => {
    const onPress = vi.fn();
    const view = render(<Scene origin={origin} onPress={onPress} />);
    const originElement =
      origin === "board"
        ? null
        : origin === "custom handler" || origin === "button" || origin === "dialog button" || origin === "backdrop"
          ? view.getByRole("button", { name: "Origin" })
          : view.getByRole("button", { name: /Origin/ });
    if (originElement) focusBy(mode, originElement);
    else if (mode === "keyboard") focusBy("keyboard", view.getByRole("button", { name: "Destination button" }));
    if (!originElement) act(() => (document.activeElement as HTMLElement | null)?.blur());

    press(key, false);
    expect(gameActions()).toBe(gameTakes(origin, mode) ? 1 : 0);
    vi.mocked(dispatchAction).mockClear();
    vi.mocked(dispatchPassTurn).mockClear();
    onPress.mockClear();

    // The origin closes (a dialog, a drawer) and focus lands on the destination.
    if (origin !== "button" && origin !== "custom handler") view.rerender(<Scene origin={null} onPress={onPress} />);
    const destinationElement = {
      button: () => view.getByRole("button", { name: "Destination button" }),
      "custom handler": () => view.getByRole("button", { name: "Destination custom" }),
      "text field": () => view.getByRole("textbox", { name: "Destination text" }),
      checkbox: () => view.getByRole("checkbox", { name: "Destination checkbox" }),
      board: () => null,
    }[destination]();
    if (destinationElement && arrival === "restore") act(() => destinationElement.focus());
    else if (destinationElement) focusBy("keyboard", destinationElement);
    else act(() => (document.activeElement as HTMLElement | null)?.blur());
    expect(document.activeElement).toBe(destinationElement ?? document.body);

    let reachedDestination = false;
    const spy = (event: Event) => {
      if ((event as KeyboardEvent).repeat) reachedDestination = true;
    };
    (destinationElement ?? document.body).addEventListener("keydown", spy);
    const repeat = press(key, true);
    (destinationElement ?? document.body).removeEventListener("keydown", spy);
    expect(repeat.event.repeat).toBe(true);

    if (destination === "text field" && key === " ") {
      // Text fields always get what a key types.
      expect(repeat.allowed).toBe(true);
      expect(reachedDestination).toBe(true);
      expect(gameActions()).toBe(0);
      expect(release(key)).toBe(true);
    } else if (destination === "board") {
      expect(gameActions()).toBe(0);
      expect(repeat.allowed).toBe(false);
      release(key);
    } else {
      // No other control is pressed or field submitted: not by the repeat, not by the release.
      expect(repeat.allowed).toBe(false);
      expect(reachedDestination).toBe(false);
      // Space acts on release, so that must be cancelled too.
      const releaseAllowed = release(key);
      if (key === " ") expect(releaseAllowed).toBe(false);
      expect(onPress).not.toHaveBeenCalled();
      expect(gameActions()).toBe(0);
    }

    // The next press is a fresh one, made a moment later than a double press would be.
    forgetPassPresses();
    vi.mocked(dispatchAction).mockClear();
    vi.mocked(dispatchPassTurn).mockClear();
    let sawFresh = false;
    const fresh = () => {
      sawFresh = true;
    };
    (destinationElement ?? document.body).addEventListener("keydown", fresh);
    press(key, false);
    (destinationElement ?? document.body).removeEventListener("keydown", fresh);
    release(key);
    expect(sawFresh).toBe(true);
    // (A fresh Enter in the field is the field's own again.)
    if (destination === "board") expect(gameActions()).toBe(1);
    if (destination === "custom handler") expect(onPress).toHaveBeenCalledTimes(1);
  });

  it.each(rows.filter((row) => row.arrival === "restore" && row.destination !== "board"))(
    "$name from $origin ($mode), released on the $destination before any repeat",
    ({ origin, mode, key, destination }) => {
      const onPress = vi.fn();
      const view = render(<Scene origin={origin} onPress={onPress} />);
      const originElement = origin === "board" ? null : view.getByRole("button", { name: /Origin/ });
      if (originElement) focusBy(mode, originElement);
      press(key, false);
      if (origin !== "button" && origin !== "custom handler") view.rerender(<Scene origin={null} onPress={onPress} />);
      const destinationElement = {
        button: () => view.getByRole("button", { name: "Destination button" }),
        "custom handler": () => view.getByRole("button", { name: "Destination custom" }),
        "text field": () => view.getByRole("textbox", { name: "Destination text" }),
        checkbox: () => view.getByRole("checkbox", { name: "Destination checkbox" }),
        board: () => null,
      }[destination]()!;
      act(() => destinationElement.focus());

      // Space acts on release: cancelled on any control, left alone in a field.
      const allowed = release(key);
      if (key === " ") expect(allowed).toBe(destination === "text field");
      expect(onPress).not.toHaveBeenCalled();
    },
  );

  it("a held Enter does not arm a new window until pressed again", () => {
    const state = buildGameState();
    useGameStore.setState({ gameState: null, waitingFor: null, viewerInteraction: passTurnEnvelopes.delegatedControlled.viewerInteraction });
    render(<Harness />);
    press("Enter", false);
    expect(gameActions()).toBe(0);

    act(() => useGameStore.setState({ gameState: state, waitingFor: state.waiting_for, viewerInteraction: null }));
    expect(press("Enter", true).allowed).toBe(false);
    expect(dispatchPassTurn).not.toHaveBeenCalled();
    release("Enter");
    press("Enter", false);
    expect(dispatchPassTurn).toHaveBeenCalledTimes(1);
  });

  it("keeps a held keyboard Enter from pressing its own control again", () => {
    const view = render(<Scene origin="button" onPress={() => {}} />);
    focusBy("keyboard", view.getByRole("button", { name: "Origin" }));
    press("Enter", false);
    expect(press("Enter", true).allowed).toBe(false);
    expect(gameActions()).toBe(0);
  });

  it.each(["Enter", " "])("does nothing with a repeat whose first press it never saw (%j)", (key) => {
    const view = render(<Scene origin={null} onPress={() => {}} />);
    expect(press(key, true).allowed).toBe(false);
    act(() => view.getByRole("button", { name: "Destination button" }).focus());
    expect(press(key, true).allowed).toBe(false);
    expect(gameActions()).toBe(0);
  });

  it.each(["Enter", " "])("a game press acts once when Tab leaves its control and comes back (%j)", (key) => {
    const view = render(<Scene origin="button" onPress={() => {}} />);
    const origin = view.getByRole("button", { name: "Origin" });
    focusBy("mouse", origin);
    press(key, false);
    focusBy("keyboard", view.getByRole("button", { name: "Destination button" }));
    focusBy("keyboard", origin);

    expect(press(key, true).allowed).toBe(false);
    expect(gameActions()).toBe(1);
  });

  it.each(["Enter", " "])("a game press held on the control it began on acts once (%j)", (key) => {
    const view = render(<Scene origin="button" onPress={() => {}} />);
    focusBy("mouse", view.getByRole("button", { name: "Origin" }));
    press(key, false);
    press(key, true);
    expect(gameActions()).toBe(1);
  });
});
