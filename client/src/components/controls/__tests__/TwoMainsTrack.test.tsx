import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Phase } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { PHASE_TILE_ORDER } from "../PhaseStopBar.tsx";
import { TwoMainsTrack } from "../TwoMainsTrack.tsx";

/** A small or touch screen (`true`) or a wide mouse one (`false`): the track is the same. */
function screenIsSmallOrTouch(small: boolean) {
  vi.spyOn(window, "matchMedia").mockImplementation((query) => ({
    matches: small && query.includes("max-width: 1499px"),
    media: query,
    addEventListener: () => {},
    removeEventListener: () => {},
  }) as unknown as MediaQueryList);
}

function at(phase: Phase, begun: Partial<Record<Phase, number>> = {}) {
  act(() => useGameStore.setState({
    gameState: buildGameState({ phase, steps_started_this_turn: begun }),
  }));
}

const track = () => screen.getByTestId("bar-phase-tiles");
const draw = () => render(<TwoMainsTrack />);

describe("TwoMainsTrack", () => {
  beforeEach(() => {
    screenIsSmallOrTouch(false);
    usePreferencesStore.setState({ phaseStops: [] });
    at("PreCombatMain");
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("shows every step as a tile, and marks only the current one", () => {
    draw();
    const tiles = within(track()).getAllByRole("button", { name: /^Phase stop:/ });
    expect(tiles.map((tile) => tile.getAttribute("data-phase"))).toEqual(PHASE_TILE_ORDER);
    expect(tiles.every((tile) => tile.querySelector("svg") !== null)).toBe(true);
    // One tile is marked current at a time; the bar's fixed name slot, not the tile, names it.
    const current = () => within(track()).getAllByRole("button", { name: /^Phase stop:/ })
      .filter((tile) => tile.getAttribute("data-phase-now") === "true").map((tile) => tile.getAttribute("data-phase"));
    expect(current()).toEqual(["PreCombatMain"]);
    at("DeclareBlockers");
    expect(current()).toEqual(["DeclareBlockers"]);
  });

  it("labels every step from phaseShortName, ignoring any extra-phase tally", () => {
    draw();
    const expected: [Phase, string][] = [
      ["Upkeep", "Upkeep"],
      ["Draw", "Draw"],
      ["PreCombatMain", "Main 1"],
      ["BeginCombat", "Combat"],
      ["DeclareAttackers", "Attackers"],
      ["DeclareBlockers", "Blockers"],
      ["CombatDamage", "Damage"],
      ["EndCombat", "End Combat"],
      ["PostCombatMain", "Main 2"],
      ["End", "End"],
      ["Cleanup", "Cleanup"],
    ];
    for (const [phase, label] of expected) {
      // An added phase's tally (CR 500.8) still labels the phase by its short
      // name, the same source main's strip reads; the client derives no ordinal.
      at(phase, { [phase]: 3 } as Partial<Record<Phase, number>>);
      expect(track().querySelector<HTMLElement>('[data-phase-now="true"] .two-mains-step-name')?.textContent, phase).toBe(label);
    }
  });

  // Main's gestures, pinned: one press on any step cycles off -> all turns -> your turn
  // -> opponents' turns -> off, on every screen, with no dialog or mark in between.
  it.each([false, true])("every step sets and clears a stop with plain presses (small or touch screen: %s)", (small) => {
    screenIsSmallOrTouch(small);
    draw();
    const steps = screen.getAllByRole("button", { name: /^Phase stop:/ });
    expect(steps).toHaveLength(11);
    expect(steps.map((step) => step.getAttribute("data-phase"))).toEqual(PHASE_TILE_ORDER);
    for (const step of steps) {
      const phase = step.getAttribute("data-phase") as Phase;
      const stopsNow = () => usePreferencesStore.getState().phaseStops.filter((s) => s.phase === phase);
      for (const scope of ["AllTurns", "OwnTurn", "OpponentsTurns"]) {
        fireEvent.click(step);
        expect(stopsNow()).toEqual([{ phase, scope }]);
      }
      fireEvent.click(step);
      expect(stopsNow()).toEqual([]);
    }
    expect(usePreferencesStore.getState().phaseStops).toEqual([]);
  });

  it("keeps one stop per step and the order the saved list had", () => {
    draw();
    fireEvent.click(track().querySelector<HTMLElement>("[data-phase='DeclareBlockers']")!);
    fireEvent.click(track().querySelector<HTMLElement>("[data-phase='Upkeep']")!);
    fireEvent.click(track().querySelector<HTMLElement>("[data-phase='DeclareBlockers']")!);
    expect(usePreferencesStore.getState().phaseStops).toEqual([
      { phase: "DeclareBlockers", scope: "OwnTurn" },
      { phase: "Upkeep", scope: "AllTurns" },
    ]);
  });

  it.each(["AllTurns", "OwnTurn", "OpponentsTurns"] as const)("marks a %s stop on its tile, word or icon alike", (scope) => {
    usePreferencesStore.setState({
      phaseStops: [
        { phase: "PreCombatMain", scope },
        { phase: "Upkeep", scope },
      ],
    });
    draw();
    for (const phase of ["PreCombatMain", "Upkeep"]) {
      const tile = track().querySelector<HTMLElement>(`[data-phase='${phase}']`)!;
      expect(tile).toHaveAttribute("data-phase-stop", scope);
      expect(tile).toHaveAttribute("aria-pressed", "true");
    }
    expect(track().querySelector("[data-phase='Draw']")).not.toHaveAttribute("data-phase-stop");
  });
});
