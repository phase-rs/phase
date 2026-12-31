import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, PriorityPassingMode } from "../../../adapter/types.ts";
import { abandonPendingDispatches } from "../../../game/dispatch.ts";
import { useGameplayPreferencesSync } from "../../../hooks/useGameplayPreferencesSync.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { PRIORITY_PASSING_MODES, usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildEngineAdapterMock } from "../../../test/factories/engineAdapterFactory.ts";
import { buildGameState, buildPlayers } from "../../../test/factories/gameStateFactory.ts";
import { PriorityModeChip } from "../PriorityModeChip.tsx";

const NAMES = {
  FullControl: "Full control",
  Standard: "Normal",
  SkipLowUseWindows: "Fewer stops",
  AutoPass: "Auto-pass",
} as const;
const initialPreferences = usePreferencesStore.getState();
const APPROVED_DESCRIPTIONS: Record<(typeof PRIORITY_PASSING_MODES)[number], string> = {
  FullControl: "Stops every time you receive priority.",
  Standard: "Stops when you can act and at your phase stops.",
  SkipLowUseWindows:
    "Skips empty upkeep, draw and end steps, even if you could act. Phase stops still apply.",
  AutoPass:
    "Passes until your next turn begins, then your previous mode returns.",
};

/** Put the local seat on `mode`: a saved base mode, or a live engine Auto-pass. */
function show(mode: PriorityPassingMode) {
  act(() => {
    usePreferencesStore.setState({ priorityPassingMode: mode === "AutoPass" ? "Standard" : mode });
    useGameStore.setState({
      gameState: buildGameState(mode === "AutoPass" ? { priority_passing_modes: { 0: "AutoPass" } } : {}),
    });
  });
}

function trigger() {
  return screen.getByRole("button", { name: /^Priority control:/ });
}

function SyncedChips() {
  useGameplayPreferencesSync();
  return <PriorityModeChip />;
}

describe("PriorityModeChip", () => {
  beforeEach(() => {
    abandonPendingDispatches();
    useGameStore.getState().reset();
    useGameStore.setState({ gameState: buildGameState(), gameMode: "ai" });
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    usePreferencesStore.setState({ priorityPassingMode: "Standard", phaseStops: [], animationSpeedMultiplier: 0 });
    useUiStore.setState({ manualManaOverride: false });
  });

  afterEach(() => {
    cleanup();
    abandonPendingDispatches();
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
    usePreferencesStore.setState({
      priorityPassingMode: initialPreferences.priorityPassingMode,
      phaseStops: initialPreferences.phaseStops,
      animationSpeedMultiplier: initialPreferences.animationSpeedMultiplier,
    });
    useUiStore.setState({ manualManaOverride: false });
    vi.restoreAllMocks();
  });

  it("explains each mode with the approved English text, on the chip and in the menu", () => {
    render(<PriorityModeChip />);
    for (const mode of PRIORITY_PASSING_MODES) {
      show(mode);
      expect(trigger().getAttribute("aria-label")).toBe(`Priority control: ${NAMES[mode]}`);
      expect(trigger()).toHaveAccessibleDescription(APPROVED_DESCRIPTIONS[mode]);
    }
    fireEvent.click(trigger());
    for (const mode of PRIORITY_PASSING_MODES) {
      expect(screen.getByRole("menuitemradio", { name: NAMES[mode] })).toHaveAccessibleDescription(APPROVED_DESCRIPTIONS[mode]);
    }
  });

  it("shows one icon-only mode trigger and one Manual chip; opening it never changes the mode", () => {
    render(<PriorityModeChip />);
    expect(within(screen.getByTestId("priority-mode-chips")).getAllByRole("button")).toHaveLength(2);
    expect(trigger()).toHaveAccessibleName("Priority control: Normal");
    expect(trigger()).toHaveAccessibleDescription("Stops when you can act and at your phase stops.");
    expect(trigger().textContent).toBe("");
    expect(trigger().querySelector("svg")).toHaveAttribute("aria-hidden", "true");
    expect(screen.queryByRole("menu")).toBeNull();

    fireEvent.click(trigger());
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
    const rows = within(screen.getByRole("menu", { name: "Priority control" })).getAllByRole("menuitemradio");
    expect(rows.map((row) => row.getAttribute("aria-label"))).toEqual(Object.values(NAMES));
    expect(rows.map((row) => row.getAttribute("aria-checked"))).toEqual(["false", "true", "false", "false"]);
    expect(rows[1]).toHaveFocus();
    for (const row of rows) {
      expect(row).toHaveAccessibleDescription();
    }
    expect(rows[2]).toHaveTextContent("Phase stops still apply.");
    expect(rows[3]).toHaveTextContent("until your next turn begins, then your previous mode returns");
  });

  it.each(PRIORITY_PASSING_MODES)("selects %s, announces its explanation, closes and returns focus", (mode) => {
    usePreferencesStore.setState({ priorityPassingMode: mode === "Standard" ? "FullControl" : "Standard" });
    render(<PriorityModeChip />);
    fireEvent.click(trigger());
    fireEvent.click(screen.getByRole("menuitemradio", { name: NAMES[mode] }));
    if (mode === "AutoPass") {
      // Auto-pass is never saved: it is a request for the engine.
      expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
      expect(useGameStore.getState().priorityModeRequest).toMatchObject({ mode, sent: false });
    } else {
      expect(usePreferencesStore.getState().priorityPassingMode).toBe(mode);
      expect(useGameStore.getState().priorityModeRequest).toBeNull();
    }
    expect(trigger()).toHaveAccessibleName(`Priority control: ${NAMES[mode]}`);
    expect(trigger()).toHaveAccessibleDescription();
    expect(trigger()).toHaveFocus();
    expect(screen.queryByRole("menu")).toBeNull();
    const description = document.getElementById(trigger().getAttribute("aria-describedby")!);
    expect(description).toHaveAttribute("aria-live", "polite");
  });

  it("tracks a mode changed by Settings or the F shortcut", () => {
    render(<PriorityModeChip />);
    act(() => usePreferencesStore.getState().setPriorityPassingMode("FullControl"));
    expect(trigger()).toHaveAccessibleName("Priority control: Full control");
    fireEvent.click(trigger());
    expect(screen.getByRole("menuitemradio", { name: "Full control" })).toHaveAttribute("aria-checked", "true");
  });

  it("shows a live engine Auto-pass and falls back to the saved mode once the engine ends it", () => {
    usePreferencesStore.setState({ priorityPassingMode: "FullControl" });
    useGameStore.setState({ gameState: buildGameState({ priority_passing_modes: { 0: "AutoPass" } }) });
    render(<PriorityModeChip />);
    expect(trigger().getAttribute("aria-label")).toBe("Priority control: Auto-pass");
    expect(trigger()).toHaveAccessibleName("Priority control: Auto-pass");

    act(() => useGameStore.setState({ gameState: buildGameState() }));

    expect(trigger().getAttribute("aria-label")).toBe("Priority control: Full control");
    expect(trigger()).toHaveAccessibleName("Priority control: Full control");
    expect(useGameStore.getState().priorityModeRequest).toBeNull();
  });

  it("asks the engine to end Auto-pass when the already saved mode is picked", () => {
    useGameStore.setState({ gameState: buildGameState({ priority_passing_modes: { 0: "AutoPass" } }) });
    render(<PriorityModeChip />);
    fireEvent.click(trigger());
    fireEvent.click(screen.getByRole("menuitemradio", { name: "Normal" }));
    expect(useGameStore.getState().priorityModeRequest).toMatchObject({ mode: "Standard", sent: false });
    expect(trigger()).toHaveAccessibleName("Priority control: Normal");
  });

  it("sends nothing when Auto-pass is picked while it is already live", () => {
    useGameStore.setState({ gameState: buildGameState({ priority_passing_modes: { 0: "AutoPass" } }) });
    render(<PriorityModeChip />);
    fireEvent.click(trigger());
    fireEvent.click(screen.getByRole("menuitemradio", { name: "Auto-pass" }));
    expect(useGameStore.getState().priorityModeRequest).toBeNull();
    expect(trigger().getAttribute("aria-label")).toBe("Priority control: Auto-pass");
    expect(trigger()).toHaveAccessibleName("Priority control: Auto-pass");
  });

  it("shows a guest its own mode while another seat is on Auto-pass", () => {
    useGameStore.setState({ gameMode: "p2p-join", gameState: buildGameState({ priority_passing_modes: { 0: "AutoPass" } }) });
    useMultiplayerStore.setState({ activePlayerId: 1 });
    render(<PriorityModeChip />);
    expect(trigger()).toHaveAccessibleName("Priority control: Normal");
  });

  it("keeps activation and Escape local; supports arrows, Home, End and Tab", () => {
    const outer = vi.fn();
    render(<div onKeyDown={outer}><PriorityModeChip /></div>);
    for (const key of ["Enter", " "]) {
      expect(fireEvent.keyDown(trigger(), { key })).toBe(true);
      expect(fireEvent.keyDown(trigger(), { key, repeat: true })).toBe(false);
    }
    expect(outer).not.toHaveBeenCalled();
    fireEvent.keyDown(trigger(), { key: "ArrowDown" });
    const rows = screen.getAllByRole("menuitemradio");
    fireEvent.keyDown(rows[1], { key: "ArrowDown" });
    expect(rows[2]).toHaveFocus();
    fireEvent.keyDown(rows[2], { key: "End" });
    expect(rows[3]).toHaveFocus();
    fireEvent.keyDown(rows[3], { key: "ArrowDown" });
    expect(rows[0]).toHaveFocus();
    fireEvent.keyDown(rows[0], { key: "ArrowUp" });
    expect(rows[3]).toHaveFocus();
    fireEvent.keyDown(rows[3], { key: "Home" });
    expect(rows[0]).toHaveFocus();
    fireEvent.keyDown(rows[0], { key: "Enter" });
    fireEvent.keyDown(rows[0], { key: " " });
    expect(outer).not.toHaveBeenCalled();
    fireEvent.keyDown(rows[0], { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    expect(trigger()).toHaveFocus();
    expect(outer).not.toHaveBeenCalled();
    fireEvent.click(trigger());
    expect(fireEvent.keyDown(screen.getByRole("menuitemradio", { name: "Normal" }), { key: "Tab" })).toBe(true);
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("focuses the selected mode again when reopened during the exit fade", () => {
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
      render(<PriorityModeChip />);
      fireEvent.click(trigger());
      expect(screen.getByRole("menuitemradio", { name: NAMES.Standard })).toHaveFocus();
      fireEvent.keyDown(window, { key: "Escape" });
      expect(trigger()).toHaveFocus();
      expect(document.querySelector('[data-popover-menu][data-state="closing"]')).not.toBeNull();

      fireEvent.keyDown(trigger(), { key: "ArrowDown" });
      expect(document.querySelector('[data-popover-menu][data-state="open"]')).not.toBeNull();
      expect(screen.getByRole("menuitemradio", { name: NAMES.Standard })).toHaveFocus();
      fireEvent.keyDown(screen.getByRole("menuitemradio", { name: NAMES.Standard }), { key: "ArrowDown" });
      expect(screen.getByRole("menuitemradio", { name: NAMES.SkipLowUseWindows })).toHaveFocus();
    } finally {
      computed.mockRestore();
      media.mockRestore();
    }
  });

  it("dismisses on an outside press without selecting a mode", () => {
    render(<PriorityModeChip />);
    fireEvent.click(trigger());
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole("menu")).toBeNull();
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
  });

  it("toggles only per-game manual mana and retains its accessible explanation and keyboard boundary", () => {
    const outer = vi.fn();
    const savedPayment = usePreferencesStore.getState().spellPaymentMode;
    render(<div onKeyDown={outer}><PriorityModeChip /></div>);
    const manual = screen.getByRole("button", { name: "Manual" });
    expect(manual).toHaveAccessibleDescription("Manual mana — this game only. Tap your own lands and mana to pay.");
    expect(manual).toHaveAttribute("aria-pressed", "false");
    fireEvent.keyDown(manual, { key: "Enter" });
    fireEvent.keyDown(manual, { key: " " });
    expect(outer).not.toHaveBeenCalled();
    fireEvent.click(manual);
    expect(manual).toHaveAttribute("aria-pressed", "true");
    expect(useUiStore.getState().manualManaOverride).toBe(true);
    fireEvent.click(manual);
    expect(useUiStore.getState().manualManaOverride).toBe(false);
    expect(usePreferencesStore.getState().spellPaymentMode).toBe(savedPayment);
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
  });

  it.each(["mode", "store"])("withholds both chips from a spectator (%s)", (source) => {
    if (source === "mode") useGameStore.setState({ gameMode: "spectate" });
    else useMultiplayerStore.setState({ isSpectator: true });
    render(<PriorityModeChip />);
    expect(screen.queryByTestId("priority-mode-chips")).toBeNull();
  });

  it.each([3, 4])("syncs the non-first local seat at a %s-player table, never the active/perspective seat", async (seats) => {
    let state = buildGameState({
      players: buildPlayers(Array.from({ length: seats }, (_, id) => id)),
      active_player: 0,
      priority_player: 0,
      turn_decision_controller: 2,
      priority_passing_modes: { 0: "FullControl", 1: "AutoPass", 2: "Standard" },
    });
    const adapter = buildEngineAdapterMock(state, {
      getState: vi.fn(async () => state),
      submitAction: vi.fn(async (action: GameAction, actor: number) => {
        if (action.type === "SetPriorityPassingMode") {
          state = { ...state, priority_passing_modes: { ...state.priority_passing_modes, [actor]: action.data.mode } };
        }
        return { events: [] };
      }),
    });
    useMultiplayerStore.setState({ activePlayerId: 2 });
    useGameStore.setState({ adapter, gameState: state, gameMode: "online", waitingFor: state.waiting_for, engineCommitEpoch: 1 });
    render(<SyncedChips />);
    await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledWith({ type: "SetPriorityPassingMode", data: { mode: "Standard" } }, 2));
    expect(trigger()).toHaveAccessibleName("Priority control: Normal");
    fireEvent.click(trigger());
    fireEvent.click(screen.getByRole("menuitemradio", { name: "Fewer stops" }));
    await waitFor(() => expect(adapter.submitAction).toHaveBeenCalledWith({ type: "SetPriorityPassingMode", data: { mode: "SkipLowUseWindows" } }, 2));
    expect(state.priority_passing_modes).toMatchObject({ 0: "FullControl", 1: "AutoPass", 2: "SkipLowUseWindows" });
    expect(trigger()).toHaveAccessibleName("Priority control: Fewer stops");
  });
});
