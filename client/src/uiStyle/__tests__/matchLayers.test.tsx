import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameState } from "../../adapter/types";
import { normalizeEvents } from "../../animation/eventNormalizer";
import type { AnimationStep } from "../../animation/types";
import { useAnimationStore } from "../../stores/animationStore";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { EncounterSplash } from "../EncounterSplash";
import { MatchFx } from "../MatchFx";
import { StyleBoundary } from "../StyleBoundary";

const initialGame = useGameStore.getState();
const initialAnimation = useAnimationStore.getState();
const initialPreferences = usePreferencesStore.getState();

beforeEach(() => {
  vi.useFakeTimers();
  useGameStore.setState({
    ...initialGame,
    gameMode: "ai",
    gameState: {
      players: [{ id: 0 }, { id: 1 }],
      objects: { 7: { name: "Grizzly Bears", face_down: false }, 8: { name: "Hidden", face_down: true } },
    } as unknown as GameState,
  }, true);
  useMultiplayerStore.setState({ playerNames: new Map([[1, "Rival"]]) });
  useAnimationStore.setState(initialAnimation, true);
  usePreferencesStore.setState(initialPreferences, true);
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("EncounterSplash", () => {
  const show = () => render(<MemoryRouter initialEntries={["/game/abc"]}><EncounterSplash /></MemoryRouter>);

  it("names you as you and the opponent by name, then leaves", () => {
    show();
    const names = [...screen.getByTestId("encounter-splash").querySelectorAll("li span")].map((node) => node.textContent);
    expect(names).toEqual(["You", "Rival"]);
    act(() => { vi.advanceTimersByTime(2000); });
    expect(screen.queryByTestId("encounter-splash")).toBeNull();
  });

  it("does not run out while the board holds up the first paint", () => {
    const paint: FrameRequestCallback[] = [];
    const raf = vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => paint.push(callback));
    show();
    act(() => { vi.advanceTimersByTime(3000); });
    expect(screen.queryByTestId("encounter-splash")).not.toBeNull();
    act(() => { paint.shift()?.(0); paint.shift()?.(16); vi.advanceTimersByTime(2000); });
    expect(screen.queryByTestId("encounter-splash")).toBeNull();
    raf.mockRestore();
  });

  it("is skipped by a press or a key, and does not come back in the same match", () => {
    const { rerender } = show();
    fireEvent.click(screen.getByTestId("encounter-splash"));
    expect(screen.queryByTestId("encounter-splash")).toBeNull();
    rerender(<MemoryRouter initialEntries={["/game/abc"]}><EncounterSplash /></MemoryRouter>);
    expect(screen.queryByTestId("encounter-splash")).toBeNull();
    cleanup();
    show();
    const underneath = vi.fn();
    window.addEventListener("keydown", underneath);
    fireEvent.keyDown(document.body, { key: " " });
    window.removeEventListener("keydown", underneath);
    expect(screen.queryByTestId("encounter-splash")).toBeNull();
    // Spent on the splash: the key must not also pass priority.
    expect(underneath).not.toHaveBeenCalled();
  });
});

describe("MatchFx", () => {
  const present = (event: AnimationStep["effects"][number]["event"]) =>
    act(() => {
      const step: AnimationStep = { effects: [{ event, duration: 300 }], duration: 300 };
      useAnimationStore.setState((state) => ({
        activeStep: { ...state.activeStep, ...step } as typeof state.activeStep,
        activeGeneration: state.activeGeneration + 1,
      }));
    });
  const cast = (id: number) => present({ type: "SpellCast", data: { card_id: 1, controller: 0, object_id: id } });

  it("names the spell being cast, and clears it away", () => {
    const { container } = render(<MatchFx />);
    cast(7);
    expect(container.querySelector(".fx-cast")?.textContent).toBe("Grizzly Bears");
    act(() => { vi.advanceTimersByTime(3000); });
    expect(container.querySelector(".fx-cast")).toBeNull();
  });

  it("never names a face-down spell", () => {
    const { container } = render(<MatchFx />);
    cast(8);
    expect(container.querySelector(".fx")).toBeNull();
  });

  // Through the real normalizer: what a match shows is only what it lets through.
  const update = (...events: GameEvent[]) => {
    act(() => useGameStore.setState({ events }));
    for (const step of normalizeEvents(events)) {
      act(() => useAnimationStore.setState((state) => ({
        activeStep: { ...state.activeStep, ...step } as typeof state.activeStep,
        activeGeneration: state.activeGeneration + 1,
      })));
      act(() => { vi.advanceTimersByTime(600); });
    }
  };
  const strike = (source_id: number): GameEvent =>
    ({ type: "DamageDealt", data: { source_id, target: { Player: 1 }, amount: 2, is_combat: true } });
  const withHud = (test: (container: HTMLElement) => void) => {
    const { container } = render(<><div data-player-hud="1" /><MatchFx /></>);
    test(container);
  };

  it("charges when an update declares attackers", () => withHud((container) => {
    update({ type: "AttackersDeclared", data: { attacker_ids: [4, 5], defending_player: 1 } });
    expect(container.querySelectorAll(".fx-attack")).toHaveLength(1);
  }));

  it("counts a line of attackers up as one combo, and starts again later", () => withHud((container) => {
    update(strike(4), strike(5), strike(6));
    expect(container.querySelector(".fx-combo")?.textContent).toBe("×3");
    act(() => { vi.advanceTimersByTime(4000); });
    update(strike(4));
    expect(container.querySelector(".fx-combo")).toBeNull();
  }));

  it("draws a blow on a player in full, heavier for more damage, and plainly when effects are reduced", () => withHud((container) => {
    const blow = (amount: number) => {
      update({ type: "DamageDealt", data: { source_id: 4, target: { Player: 1 }, amount, is_combat: true } });
      const strike = [...container.querySelectorAll<HTMLElement>(".fx-strike")].at(-1);
      return { weight: strike?.dataset.weight, bits: strike?.querySelectorAll(".bit").length };
    };
    expect(blow(2)).toEqual({ weight: "light", bits: 16 });
    expect(blow(6)).toEqual({ weight: "heavy", bits: 16 });
    usePreferencesStore.setState({ vfxQuality: "reduced" });
    expect(blow(6)).toEqual({ weight: "heavy", bits: 0 });
    act(() => { vi.advanceTimersByTime(4000); });
    expect(container.querySelector(".fx-strike")).toBeNull();
  }));

  it("draws nothing at minimal effects", () => {
    usePreferencesStore.setState({ vfxQuality: "minimal" });
    const { container } = render(<MatchFx />);
    cast(7);
    expect(container.querySelector(".fx")).toBeNull();
  });
});

it("StyleBoundary shows the default look when a style fails", () => {
  const error = vi.spyOn(console, "error").mockImplementation(() => {});
  const Broken = () => { throw new Error("chunk missing"); };
  render(<StyleBoundary fallback={<p>default look</p>}><Broken /></StyleBoundary>);
  expect(screen.getByText("default look")).toBeTruthy();
  error.mockRestore();
});
