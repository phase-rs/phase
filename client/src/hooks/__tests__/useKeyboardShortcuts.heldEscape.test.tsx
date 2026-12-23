import { act, useRef, useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";

import type { GameAction, WaitingFor } from "../../adapter/types";
import { HelpSheet } from "../../components/help/HelpSheet";
import { FocusScope } from "../../components/ui/FocusScope";
import { useKeyboardShortcuts } from "../useKeyboardShortcuts";
import { dispatchAction } from "../../game/dispatch";
import { useGameStore } from "../../stores/gameStore";
import { useUiStore } from "../../stores/uiStore";
import {
  buildGameState,
  buildManaPaymentWaitingFor,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  buildTriggerTargetSelectionWaitingFor,
} from "../../test/factories/gameStateFactory";

vi.mock("../../game/dispatch", async (importOriginal) => {
  const actual = await importOriginal<Record<string, unknown>>();
  return {
    ...actual,
    dispatchAction: vi.fn().mockResolvedValue(undefined),
  };
});

let storeDispatch = vi.fn().mockResolvedValue([]);

function sentActions() {
  return [
    ...storeDispatch.mock.calls.map((c) => c[0]),
    ...vi.mocked(dispatchAction).mock.calls.map((c) => c[0]),
  ];
}

function Harness() {
  useKeyboardShortcuts();
  return <HelpSheet />;
}

function SettingsHarness() {
  useKeyboardShortcuts();
  const [settingsOpen, setSettingsOpen] = useState(true);
  const overlayRef = useRef<HTMLDivElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  return (
    <>
      <HelpSheet />
      <FocusScope
        active={settingsOpen}
        containerRef={dialogRef}
        ownerRef={overlayRef}
        onEscape={() => setSettingsOpen(false)}
      >
        {({ onKeyDown }) =>
          settingsOpen ? (
            <div ref={overlayRef} onKeyDown={onKeyDown}>
              <div ref={dialogRef} role="dialog" aria-label="Settings" tabIndex={-1}>
                <button type="button">Gameplay</button>
              </div>
            </div>
          ) : null
        }
      </FocusScope>
    </>
  );
}

afterEach(() => {
  cleanup();
  useUiStore.setState({ helpSheetOpen: false, flexEditMode: false });
  vi.mocked(dispatchAction).mockClear();
});

function pressEscapeFrom(element: Element | null, type: "keydown" | "keyup", repeat = false) {
  act(() => {
    (element ?? document.body).dispatchEvent(
      new KeyboardEvent(type, { key: "Escape", code: "Escape", bubbles: true, cancelable: true, repeat }),
    );
  });
}

function pressEscape(type: "keydown" | "keyup", repeat = false) {
  pressEscapeFrom(document.body, type, repeat);
}

const HELP_SEARCH_PLACEHOLDER = "Search help or shortcuts";

function seedWaitingState(makeWaitingFor: () => WaitingFor) {
  storeDispatch = vi.fn().mockResolvedValue([]);
  vi.mocked(dispatchAction).mockClear();
  const gameState = buildGameState({ waiting_for: makeWaitingFor() });
  act(() => {
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, dispatch: storeDispatch, stateHistory: [] });
  });
  return storeDispatch;
}

const WAITING_STATES: ReadonlyArray<readonly [string, () => WaitingFor, GameAction]> = [
  [
    "optional trigger",
    () =>
      buildTriggerTargetSelectionWaitingFor({
        data: {
          player: 0,
          target_slots: [buildTargetSelectionSlot({ optional: true })],
          target_constraints: [],
          selection: buildTargetSelectionProgress(),
        },
      }),
    { type: "ChooseTarget", data: { target: null } },
  ],
  ["mana payment", () => buildManaPaymentWaitingFor(), { type: "CancelCast" }],
];

describe.each(WAITING_STATES)("held Escape in %s", (_name, makeWaitingFor, expectedAction) => {
  it("help sheet: the press closes it, repeats stay inert, a fresh press after keyup dispatches", () => {
    seedWaitingState(makeWaitingFor);
    render(<Harness />);
    act(() => useUiStore.setState({ helpSheetOpen: true }));
    expect(screen.getByRole("dialog")).toBeInTheDocument();

    pressEscape("keydown");
    expect(useUiStore.getState().helpSheetOpen).toBe(false);
    expect(sentActions()).toEqual([]);

    pressEscape("keydown", true);
    expect(sentActions()).toEqual([]);

    pressEscape("keyup");
    pressEscape("keydown");
    expect(sentActions()).toEqual([expectedAction]);
  });

  it("help sheet search box: the press closes it, repeats stay inert, a fresh press after keyup dispatches", async () => {
    seedWaitingState(makeWaitingFor);
    render(<Harness />);
    act(() => useUiStore.setState({ helpSheetOpen: true }));
    const search = screen.getByPlaceholderText(HELP_SEARCH_PLACEHOLDER);
    await waitFor(() => expect(search).toHaveFocus());

    pressEscapeFrom(document.activeElement, "keydown");
    expect(useUiStore.getState().helpSheetOpen).toBe(false);
    expect(sentActions()).toEqual([]);

    pressEscapeFrom(document.activeElement, "keydown", true);
    expect(sentActions()).toEqual([]);

    pressEscapeFrom(document.activeElement, "keyup");
    pressEscapeFrom(document.activeElement, "keydown");
    expect(sentActions()).toEqual([expectedAction]);
  });

  it("help sheet search box: focus returns to the outside button and the held repeat stays inert", async () => {
    seedWaitingState(makeWaitingFor);
    render(<>
      <button type="button">outside</button>
      <Harness />
    </>);
    const outside = screen.getByRole("button", { name: "outside" });
    outside.focus();
    expect(outside).toHaveFocus();
    act(() => useUiStore.setState({ helpSheetOpen: true }));
    const search = screen.getByPlaceholderText(HELP_SEARCH_PLACEHOLDER);
    await waitFor(() => expect(search).toHaveFocus());

    pressEscapeFrom(document.activeElement, "keydown");
    expect(useUiStore.getState().helpSheetOpen).toBe(false);
    expect(sentActions()).toEqual([]);
    await waitFor(() => expect(outside).toHaveFocus());

    pressEscapeFrom(document.activeElement, "keydown", true);
    expect(sentActions()).toEqual([]);

    pressEscapeFrom(document.activeElement, "keyup");
    pressEscapeFrom(document.activeElement, "keydown");
    expect(sentActions()).toEqual([expectedAction]);
  });

  it("troubleshooting over the help sheet: Escape does what it did before this fix", async () => {
    seedWaitingState(makeWaitingFor);
    render(<Harness />);
    act(() => useUiStore.setState({ helpSheetOpen: true }));
    const search = screen.getByPlaceholderText(HELP_SEARCH_PLACEHOLDER);
    await waitFor(() => expect(search).toHaveFocus());

    fireEvent.click(screen.getByRole("button", { name: "Troubleshooting" }));
    const troubleshooting = await screen.findByRole("dialog", { name: "Troubleshooting" });
    await waitFor(() => expect(troubleshooting).toHaveFocus());

    pressEscapeFrom(document.activeElement, "keydown");
    expect(screen.queryByRole("dialog", { name: "Troubleshooting" })).not.toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: "Help & Shortcuts" })).toBeInTheDocument();
    expect(useUiStore.getState().helpSheetOpen).toBe(true);
    expect(sentActions()).toEqual([]);
  });

  it("Flex Layout edit mode: the press exits it, repeats stay inert, a fresh press after keyup dispatches", () => {
    seedWaitingState(makeWaitingFor);
    render(<Harness />);
    act(() => useUiStore.setState({ flexEditMode: true }));

    pressEscape("keydown");
    expect(useUiStore.getState().flexEditMode).toBe(false);
    expect(sentActions()).toEqual([]);

    pressEscape("keydown", true);
    expect(sentActions()).toEqual([]);

    pressEscape("keyup");
    pressEscape("keydown");
    expect(sentActions()).toEqual([expectedAction]);
  });
});

it("Escape held to close a FocusScope dialog stays inert after Help opens and closes", () => {
  seedWaitingState(buildManaPaymentWaitingFor);
  render(<SettingsHarness />);
  const control = screen.getByRole("button", { name: "Gameplay" });
  control.focus();
  expect(control).toHaveFocus();

  pressEscapeFrom(control, "keydown");
  expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument();
  expect(sentActions()).toEqual([]);

  // Escape is still held: open Help with ?, then close it before the repeat.
  act(() => {
    window.dispatchEvent(
      new KeyboardEvent("keydown", { key: "?", code: "Slash", bubbles: true, cancelable: true }),
    );
  });
  expect(useUiStore.getState().helpSheetOpen).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "Close help" }));
  expect(useUiStore.getState().helpSheetOpen).toBe(false);

  pressEscape("keydown", true);
  expect(sentActions()).toEqual([]);

  pressEscape("keyup");
  pressEscape("keydown");
  expect(sentActions()).toEqual([{ type: "CancelCast" }]);
});

it("window blur clears the held-key memory so a later repeat is not suppressed", () => {
  seedWaitingState(buildManaPaymentWaitingFor);
  render(<Harness />);
  act(() => useUiStore.setState({ helpSheetOpen: true }));

  pressEscape("keydown");
  expect(useUiStore.getState().helpSheetOpen).toBe(false);
  expect(sentActions()).toEqual([]);

  act(() => { window.dispatchEvent(new Event("blur")); });
  pressEscape("keydown", true);
  expect(sentActions()).toContainEqual({ type: "CancelCast" });
});
