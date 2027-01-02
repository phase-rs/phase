import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameState } from "../../adapter/types";
import { normalizeEvents } from "../../animation/eventNormalizer";
import { stepLandings } from "../../animation/stepLandings";
import type { AnimationStep } from "../../animation/types";
import { useAnimationStore } from "../../stores/animationStore";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useActiveUiStyle } from "../applyUiStyle";
import { MatchFx } from "../MatchFx";
import { StyleBoundary } from "../StyleBoundary";
import UiStyleLayer from "../UiStyleLayer";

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
  const show = (path = "/game/abc") => render(
    <MemoryRouter initialEntries={[path]}><UiStyleLayer style="versus" /></MemoryRouter>);
  const splash = () => screen.queryByTestId("encounter-splash");
  /** A match's first board arrives. */
  const open = (gameId: string, players: object[] = [{ id: 0 }, { id: 1 }], rest: object = {}) =>
    act(() => useGameStore.setState({ gameId, gameState: { players, objects: {}, ...rest } as unknown as GameState }));
  const moves = (value: boolean) => act(() => useActiveUiStyle.setState({ moves: value }));
  let match = 0;
  const newMatch = () => `match-${++match}`;

  beforeEach(() => {
    useGameStore.setState({ gameId: null, gameState: null });
    useActiveUiStyle.setState({ style: "versus", moves: true });
  });

  it("names you as you and the opponent by name, then leaves", () => {
    show();
    open(newMatch());
    expect([...splash()!.querySelectorAll("li span")].map((node) => node.textContent)).toEqual(["You", "Rival"]);
    expect(splash()!.querySelector(".enc__vs")).not.toBeNull();
    act(() => { vi.advanceTimersByTime(2000); });
    expect(splash()).toBeNull();
  });

  it.each([0.5, 1.5])("lasts as long as the animation speed says (%s)", (animationSpeedMultiplier) => {
    usePreferencesStore.setState({ animationSpeedMultiplier });
    show();
    open(newMatch());
    expect(splash()!.style.getPropertyValue("--st-pace")).toBe(String(animationSpeedMultiplier));
    act(() => { vi.advanceTimersByTime(1900 * animationSpeedMultiplier - 100); });
    expect(splash()).not.toBeNull();
    act(() => { vi.advanceTimersByTime(200); });
    expect(splash()).toBeNull();
  });

  it("does not run out while the board holds up the first paint", () => {
    const paint: FrameRequestCallback[] = [];
    const raf = vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => paint.push(callback));
    show();
    open(newMatch());
    act(() => { vi.advanceTimersByTime(3000); });
    expect(splash()).not.toBeNull();
    act(() => { paint.shift()?.(0); paint.shift()?.(16); vi.advanceTimersByTime(2000); });
    expect(splash()).toBeNull();
    raf.mockRestore();
  });

  it("is skipped by a press, or by a key that then does nothing else", () => {
    show();
    open(newMatch());
    fireEvent.click(splash()!);
    expect(splash()).toBeNull();
    open(newMatch());
    const underneath = vi.fn();
    window.addEventListener("keydown", underneath);
    fireEvent.keyDown(document.body, { key: " " });
    window.removeEventListener("keydown", underneath);
    expect(splash()).toBeNull();
    // Spent on the splash: the key must not also pass priority.
    expect(underneath).not.toHaveBeenCalled();
  });

  it("does not come back when motion or the style changes in the same match, and does for the next one", () => {
    const first = show();
    const playing = newMatch();
    open(playing);
    fireEvent.click(splash()!);
    moves(false);
    moves(true);
    expect(splash()).toBeNull();
    // Another style, by way of the default look, which has no layer.
    first.unmount();
    show();
    expect(splash()).toBeNull();
    // The engine recovers, or the match is resumed.
    act(() => useGameStore.setState({ gameId: null, gameState: null }));
    open(playing);
    expect(splash()).toBeNull();
    open(newMatch());
    expect(splash()).not.toBeNull();
  });

  it("is over for good when motion is turned off during it or before it", () => {
    show();
    open(newMatch());
    moves(false);
    moves(true);
    expect(splash()).toBeNull();
    moves(false);
    open(newMatch());
    moves(true);
    expect(splash()).toBeNull();
  });

  it("does not open a match that was already under way", () => {
    open(newMatch());
    show();
    expect(splash()).toBeNull();
  });

  const four = [{ id: 0 }, { id: 1 }, { id: 2 }, { id: 3 }];

  it("lists opponents who are each on their own as seats, not as a side", () => {
    show();
    open(newMatch(), four);
    expect(splash()!.dataset.layout).toBe("roster");
    expect(splash()!.querySelectorAll("ul")).toHaveLength(1);
    expect(splash()!.querySelectorAll("li")).toHaveLength(4);
    expect(splash()!.querySelector(".enc__vs")).toBeNull();
    expect(splash()!.querySelector("small")).toBeNull();
  });

  it("marks the teammate the engine names in a team game", () => {
    show();
    open(newMatch(), four, {
      format_config: { team_based: true },
      derived: { teammates: { 0: [1], 1: [0], 2: [3], 3: [2] } },
    });
    expect([...splash()!.querySelectorAll("li")].map((seat) => seat.querySelector("small")?.textContent ?? null))
      .toEqual([null, "Ally", null, null]);
    expect(splash()!.querySelector(".enc__vs")).toBeNull();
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
      act(() => {
        const landings = stepLandings(step.effects);
        for (const effect of step.effects) if (landings.isPending(effect)) landings.registerHit(effect, () => {})();
      });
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
