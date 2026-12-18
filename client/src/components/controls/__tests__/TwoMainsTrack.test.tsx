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
const draw = () => render(<TwoMainsTrack compact={false} />);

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

  it("shows the combat steps in words only while combat runs, as dots otherwise", () => {
    draw();
    const combat = screen.getByTestId("two-mains-combat");
    expect(combat).not.toHaveAttribute("data-in-combat");
    expect(within(combat).getAllByRole("button")).toHaveLength(5);
    expect(combat.querySelectorAll("[data-step-look='dot']")).toHaveLength(5);
    expect(within(track()).getByText("Main 1")).toBeInTheDocument();
    expect(within(track()).getByText("Main 2")).toBeInTheDocument();

    at("DeclareBlockers");
    expect(screen.getByTestId("two-mains-combat")).toHaveAttribute("data-in-combat", "true");
    expect(within(screen.getByTestId("two-mains-combat")).getByText("Blockers")).toBeInTheDocument();
  });

  it("numbers an added combat and an added main phase once they begin", () => {
    draw();
    at("DeclareAttackers", { BeginCombat: 2 });
    expect(within(track()).getByText("Combat 2")).toBeInTheDocument();
    at("PostCombatMain", { PostCombatMain: 2 });
    expect(within(track()).getByText("Main 3")).toBeInTheDocument();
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

  it.each([
    ["AllTurns", "amber"],
    ["OwnTurn", "emerald"],
    ["OpponentsTurns", "rose"],
  ] as const)("shows a %s stop in %s on a word step and on a dot step", (scope, hue) => {
    usePreferencesStore.setState({
      phaseStops: [
        { phase: "PreCombatMain", scope },
        { phase: "Upkeep", scope },
      ],
    });
    draw();
    const word = track().querySelector<HTMLElement>("[data-phase='PreCombatMain']")!;
    const dot = track().querySelector<HTMLElement>("[data-phase='Upkeep']")!;
    expect(word).toHaveAttribute("data-phase-stop", scope);
    expect(word.querySelector(`.bg-${hue}-400`)).not.toBeNull();
    expect(dot).toHaveAttribute("data-phase-stop", scope);
    expect(dot.querySelector(`.two-mains-pip.bg-${hue}-400`)).not.toBeNull();
  });
});
