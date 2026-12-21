import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import {
  CombatPhaseIndicator,
  PhaseIndicatorLeft,
  PhaseIndicatorRight,
  PhaseTickTrack,
} from "../PhaseStopBar.tsx";

describe("PhaseStopBar", () => {
  beforeEach(() => {
    useGameStore.setState({ gameState: buildGameState() });
    usePreferencesStore.setState({ phaseStops: [], animationSpeedMultiplier: 1 });
  });

  afterEach(() => {
    cleanup();
  });

  it("cycles the selected stop through its four scope states", () => {
    render(<PhaseIndicatorLeft />);

    const mainPhase = screen.getByRole("button", {
      name: /Phase stop: First main phase\./,
    });

    expect(mainPhase).not.toHaveAttribute("title");
    expect(mainPhase).toHaveAttribute("aria-label", expect.stringContaining("Play lands and cast spells before combat."));
    expect(mainPhase).toHaveAttribute("aria-label", expect.stringContaining("No stop set: click to pause auto-pass here."));
    expect(mainPhase).toHaveAttribute("aria-label", expect.stringContaining("Current phase."));
    expect(mainPhase).toHaveAttribute("aria-pressed", "false");

    // off → AllTurns
    fireEvent.click(mainPhase);
    expect(usePreferencesStore.getState().phaseStops).toEqual([
      { phase: "PreCombatMain", scope: "AllTurns" },
    ]);
    expect(mainPhase).toHaveAttribute("aria-pressed", "true");
    expect(mainPhase).toHaveAttribute("aria-label", expect.stringContaining("Stops on every turn."));

    // AllTurns → OwnTurn
    fireEvent.click(mainPhase);
    expect(usePreferencesStore.getState().phaseStops).toEqual([
      { phase: "PreCombatMain", scope: "OwnTurn" },
    ]);
    expect(mainPhase).toHaveAttribute("aria-label", expect.stringContaining("Stops only on your turns."));

    // OwnTurn → OpponentsTurns
    fireEvent.click(mainPhase);
    expect(usePreferencesStore.getState().phaseStops).toEqual([
      { phase: "PreCombatMain", scope: "OpponentsTurns" },
    ]);
    expect(mainPhase).toHaveAttribute(
      "aria-label",
      expect.stringContaining("Stops only on opponents' turns."),
    );

    // OpponentsTurns → off
    fireEvent.click(mainPhase);
    expect(usePreferencesStore.getState().phaseStops).toEqual([]);
    expect(mainPhase).toHaveAttribute("aria-pressed", "false");
    expect(mainPhase).toHaveAttribute("aria-label", expect.stringContaining("No stop set: click to pause auto-pass here."));
  });

  it("cycles a stop in place, preserving array order", () => {
    // Order matters: `useGameplayPreferencesSync` dedupes by positional comparison, so
    // cycling must not move the touched stop to the end of the array. Seed two
    // stops and cycle the first — it must stay at index 0.
    usePreferencesStore.setState({
      phaseStops: [
        { phase: "Upkeep", scope: "AllTurns" },
        { phase: "PreCombatMain", scope: "AllTurns" },
      ],
    });
    render(<PhaseIndicatorLeft />);

    fireEvent.click(screen.getByRole("button", { name: /Phase stop: Upkeep step\./ }));

    expect(usePreferencesStore.getState().phaseStops).toEqual([
      { phase: "Upkeep", scope: "OwnTurn" },
      { phase: "PreCombatMain", scope: "AllTurns" },
    ]);
  });

  it("describes combat phase group stops", () => {
    render(<CombatPhaseIndicator />);

    expect(
      screen.getByRole("button", {
        name: /Phase stop: Declare attackers step\. The attacking player chooses attackers\./,
      }),
    ).toBeInTheDocument();
  });

  it("names only the current step and widens only its tile", () => {
    // Layout B: the current tile carries its short step name; every other tile
    // keeps the 32px box. `data-phase-current` is still the single marker the
    // amber phase tick follows.
    useGameStore.setState({ gameState: buildGameState({ phase: "DeclareAttackers" }) });

    render(
      <>
        <PhaseIndicatorLeft />
        <CombatPhaseIndicator />
      </>,
    );

    const current = screen.getByRole("button", { name: /Phase stop: Declare attackers step\./ });
    expect(current).toHaveAttribute("data-phase-current", "true");
    expect(current).toHaveTextContent("Attackers");
    expect(current).toHaveClass("lg:w-auto", "lg:min-w-8", "lg:px-2");

    const idle = screen.getByRole("button", { name: /Phase stop: Beginning of combat step\./ });
    expect(idle).not.toHaveAttribute("data-phase-current");
    expect(idle.textContent).toBe("");
    expect(idle).toHaveClass("lg:w-8");
  });

  it("fills the steps the engine reported, dims later ones and never dims a stopped one", () => {
    useGameStore.setState({
      gameState: buildGameState({
        phase: "DeclareAttackers",
        // The engine's own record: which steps began this turn. Position alone
        // is not evidence: only a step the tally counts is filled.
        steps_started_this_turn: {
          Upkeep: 1,
          Draw: 1,
          PreCombatMain: 1,
          BeginCombat: 1,
          DeclareAttackers: 1,
        },
      }),
    });
    usePreferencesStore.setState({
      // A later step with a stop must stay legible even though it has not
      // happened yet. The phase reading applies to every tile group.
      phaseStops: [{ phase: "EndCombat", scope: "OwnTurn" }],
    });

    render(
      <>
        <PhaseIndicatorLeft />
        <CombatPhaseIndicator />
      </>,
    );

    const upkeep = screen.getByRole("button", { name: /Phase stop: Upkeep step\./ });
    expect(upkeep).toHaveAttribute("data-phase-done", "true");
    expect(upkeep.querySelector("[data-phase-done-underline]")).not.toBeNull();

    const draw = screen.getByRole("button", { name: /Phase stop: Draw step\./ });
    expect(draw).toHaveAttribute("data-phase-done", "true");

    const attackers = screen.getByRole("button", { name: /Phase stop: Declare attackers step\./ });
    expect(attackers).toHaveAttribute("data-phase-current", "true");
    expect(attackers).not.toHaveAttribute("data-phase-done");

    const blockers = screen.getByRole("button", { name: /Phase stop: Declare blockers step\./ });
    expect(blockers).toHaveAttribute("data-phase-dimmed", "true");
    expect(blockers).toHaveClass("opacity-55");

    const endCombat = screen.getByRole("button", { name: /Phase stop: End of combat step\./ });
    expect(endCombat).not.toHaveAttribute("data-phase-dimmed");
    expect(endCombat).not.toHaveClass("opacity-55");
  });

  it("never fills a step the engine skipped", () => {
    useGameStore.setState({
      // CR 508.8: no attackers, so declare blockers and combat damage never
      // began and are absent from the engine's tally. The current step is
      // postcombat main.
      gameState: buildGameState({
        phase: "PostCombatMain",
        steps_started_this_turn: {
          Upkeep: 1,
          Draw: 1,
          PreCombatMain: 1,
          BeginCombat: 1,
          PostCombatMain: 1,
        },
      }),
    });

    render(
      <>
        <CombatPhaseIndicator />
        <PhaseIndicatorRight />
      </>,
    );

    for (const name of [
      /Phase stop: Declare blockers step\./,
      /Phase stop: Combat damage step\./,
    ]) {
      const skipped = screen.getByRole("button", { name });
      expect(skipped).not.toHaveAttribute("data-phase-done");
      expect(skipped.querySelector("[data-phase-done-underline]")).toBeNull();
      // It is behind the current step but was never reported: neither filled
      // nor dimmed as "later".
      expect(skipped).not.toHaveAttribute("data-phase-dimmed");
    }

    const postCombat = screen.getByRole("button", { name: /Phase stop: Second main phase\./ });
    expect(postCombat).toHaveAttribute("data-phase-current", "true");
  });

  it("keeps a step filled when an extra combat moves the turn back over it", () => {
    useGameStore.setState({
      // An added combat (CR 500.8) after the second main: begin-combat has now
      // begun twice, and the second main phase already happened, so it stays
      // filled although the turn has moved back before it.
      gameState: buildGameState({
        phase: "BeginCombat",
        steps_started_this_turn: {
          Upkeep: 1,
          Draw: 1,
          PreCombatMain: 1,
          BeginCombat: 2,
          DeclareAttackers: 1,
          DeclareBlockers: 1,
          CombatDamage: 1,
          EndCombat: 1,
          PostCombatMain: 1,
        },
      }),
    });

    render(
      <>
        <PhaseIndicatorRight />
        <CombatPhaseIndicator />
      </>,
    );

    const secondMain = screen.getByRole("button", { name: /Phase stop: Second main phase\./ });
    expect(secondMain).toHaveAttribute("data-phase-done", "true");
    expect(secondMain).not.toHaveAttribute("data-phase-dimmed");

    // The first combat's steps each began once, so they all read done even
    // though the turn is back at its beginning.
    for (const name of [
      /Phase stop: Declare attackers step\./,
      /Phase stop: Declare blockers step\./,
      /Phase stop: Combat damage step\./,
      /Phase stop: End of combat step\./,
    ]) {
      const combatStep = screen.getByRole("button", { name });
      expect(combatStep).toHaveAttribute("data-phase-done", "true");
      expect(combatStep).not.toHaveAttribute("data-phase-dimmed");
    }

    const beginCombat = screen.getByRole("button", { name: /Phase stop: Beginning of combat step\./ });
    expect(beginCombat).toHaveAttribute("data-phase-current", "true");
    expect(beginCombat).not.toHaveAttribute("data-phase-done");

    const end = screen.getByRole("button", { name: /Phase stop: End step\./ });
    expect(end).not.toHaveAttribute("data-phase-done");
    expect(end).toHaveAttribute("data-phase-dimmed", "true");
  });

  it("fills the steps a resumed mid-turn board already passed", () => {
    // The board attached during declare blockers: the engine's own record
    // carries every step this turn already began, so the passed tiles read
    // done without this client having watched them.
    useGameStore.setState({
      gameState: buildGameState({
        phase: "DeclareBlockers",
        steps_started_this_turn: {
          Untap: 1,
          Upkeep: 1,
          Draw: 1,
          PreCombatMain: 1,
          BeginCombat: 1,
          DeclareAttackers: 1,
          DeclareBlockers: 1,
        },
      }),
    });

    render(
      <>
        <PhaseIndicatorLeft />
        <CombatPhaseIndicator />
      </>,
    );

    for (const name of [
      /Phase stop: Upkeep step\./,
      /Phase stop: Draw step\./,
      /Phase stop: First main phase\./,
      /Phase stop: Declare attackers step\./,
    ]) {
      expect(screen.getByRole("button", { name })).toHaveAttribute(
        "data-phase-done",
        "true",
      );
    }

    const blockers = screen.getByRole("button", { name: /Phase stop: Declare blockers step\./ });
    expect(blockers).toHaveAttribute("data-phase-current", "true");
    expect(blockers).not.toHaveAttribute("data-phase-done");

    const damage = screen.getByRole("button", { name: /Phase stop: Combat damage step\./ });
    expect(damage).not.toHaveAttribute("data-phase-done");
    expect(damage).toHaveAttribute("data-phase-dimmed", "true");
  });

  it("starts a new turn with no fills from the previous turn's tally", () => {
    useGameStore.setState({
      gameState: buildGameState({
        phase: "PreCombatMain",
        steps_started_this_turn: { Upkeep: 1, Draw: 1, PreCombatMain: 1 },
      }),
    });

    render(<PhaseIndicatorLeft />);

    const main = screen.getByRole("button", { name: /Phase stop: First main phase\./ });
    expect(main).toHaveAttribute("data-phase-current", "true");

    act(() => {
      useGameStore.setState({
        // The engine cleared its tally when the next turn began (CR 500.1);
        // only the new turn's upkeep has begun so far.
        gameState: buildGameState({
          turn_number: 2,
          phase: "Upkeep",
          steps_started_this_turn: { Upkeep: 1 },
        }),
      });
    });

    expect(
      screen.getByRole("button", { name: /Phase stop: First main phase\./ }),
    ).not.toHaveAttribute("data-phase-done");
    expect(
      screen.getByRole("button", { name: /Phase stop: Draw step\./ }),
    ).not.toHaveAttribute("data-phase-done");
    expect(
      screen.getByRole("button", { name: /Phase stop: Upkeep step\./ }),
    ).toHaveAttribute("data-phase-current", "true");
  });

  it("outlines a stopped tile and replaces the dot with a scope-coloured bar", () => {
    usePreferencesStore.setState({
      phaseStops: [{ phase: "Draw", scope: "OpponentsTurns" }],
    });

    render(<PhaseIndicatorLeft />);

    const draw = screen.getByRole("button", { name: /Phase stop: Draw step\./ });
    expect(draw).toHaveClass("border-rose-400");

    const bar = draw.querySelector("[data-phase-stop-bar]");
    expect(bar).not.toBeNull();
    expect(bar).toHaveClass("bg-rose-400");
    expect(bar).toHaveClass("h-1");
    // The old 4px dot is gone: the stop is the outline plus this bar.
    expect(draw.querySelector(".rounded-full")).toBeNull();
  });

  it("flashes the tile that just became current, and not at animation speed 0", () => {
    useGameStore.setState({ gameState: buildGameState({ phase: "Upkeep" }) });
    render(<PhaseIndicatorLeft />);

    const draw = screen.getByRole("button", { name: /Phase stop: Draw step\./ });
    expect(draw).not.toHaveClass("phase-tile-flash");

    act(() => {
      useGameStore.setState({ gameState: buildGameState({ phase: "Draw" }) });
    });
    expect(draw).toHaveClass("phase-tile-flash");

    act(() => {
      usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    });
    const main = screen.getByRole("button", { name: /Phase stop: First main phase\./ });
    act(() => {
      useGameStore.setState({ gameState: buildGameState({ phase: "PreCombatMain" }) });
    });
    expect(main).toHaveAttribute("data-phase-current", "true");
    expect(main).not.toHaveClass("phase-tile-flash");
  });

  it("keeps Enter and Space on a phase tile away from the table's shortcuts", () => {
    const outer = vi.fn();
    render(
      <div onKeyDown={outer}>
        <PhaseIndicatorLeft />
      </div>,
    );
    const tile = screen.getByRole("button", { name: /Phase stop: First main phase\./ });
    fireEvent.keyDown(tile, { key: "Enter" });
    fireEvent.keyDown(tile, { key: " " });
    expect(outer).not.toHaveBeenCalled();
    fireEvent.keyDown(tile, { key: "Escape" });
    expect(outer).toHaveBeenCalledTimes(1);
  });
});

describe("PhaseTickTrack", () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("marks only the eligible inline tile across phase changes, never a seat or popover copy", () => {
    useGameStore.setState({ gameState: buildGameState({ phase: "Draw" }) });
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    const { container } = render(
      <>
        <div data-testid="seat"><PhaseIndicatorLeft /></div>
        <div data-testid="inline"><PhaseTickTrack><PhaseIndicatorLeft /></PhaseTickTrack></div>
        <div data-testid="popover"><PhaseIndicatorLeft /></div>
      </>,
    );
    const tick = () => container.querySelector<HTMLElement>(".phase-tick");
    const expectInline = (name: RegExp) => {
      expect(container.querySelectorAll("[data-phase-current]")).toHaveLength(3);
      expect(container.querySelectorAll(".phase-tick")).toHaveLength(1);
      const current = screen.getByTestId("inline").querySelector("[data-phase-current]");
      expect(current).toHaveAccessibleName(name);
      expect(tick()?.parentElement).toBe(current);
      for (const copy of ["seat", "popover"]) expect(screen.getByTestId(copy)).not.toContainElement(tick());
    };
    expectInline(/Draw step/);
    act(() => useGameStore.setState({ gameState: buildGameState({ phase: "PreCombatMain" }) }));
    expectInline(/First main phase/);
    act(() => useGameStore.setState({ gameState: buildGameState({ phase: "Untap" }) }));
    expect(tick()).toBeNull();
  });

  it("cancels a flight when its track leaves and suppresses it for speed zero and reduced motion", () => {
    const media = Object.assign(new EventTarget(), { matches: false });
    vi.stubGlobal("matchMedia", () => media);
    // Tiles drawn at twice their layout size: the flight still covers screen px.
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(20);
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const draw = this.getAttribute("aria-label")?.includes("Draw step");
      const shifted = this.parentElement?.firstElementChild?.hasAttribute("data-phase-current");
      return new DOMRect(draw ? (shifted ? 180 : 100) : 20, 50, 40, 30);
    });
    const cancel = vi.fn();
    const animate = vi.fn(() => ({ cancel }));
    const original = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "animate");
    Object.defineProperty(HTMLElement.prototype, "animate", { configurable: true, value: animate });
    try {
      usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
      useGameStore.setState({ gameState: buildGameState({ phase: "Upkeep" }) });
      const view = render(<PhaseTickTrack><PhaseIndicatorLeft /></PhaseTickTrack>);
      act(() => useGameStore.setState({ gameState: buildGameState({ phase: "Draw" }) }));
      expect(animate).toHaveBeenCalledTimes(1);
      act(() => useGameStore.setState({ gameState: buildGameState({ phase: "Upkeep" }) }));
      expect(animate).toHaveBeenLastCalledWith([
        { transform: "translate(80px, 0px)" },
        expect.anything(),
        { transform: "translate(0, 0)" },
      ], expect.anything());
      cancel.mockClear();
      view.rerender(<PhaseTickTrack enabled={false}><PhaseIndicatorLeft /></PhaseTickTrack>);
      expect(cancel).toHaveBeenCalled();
      expect(view.container.querySelector(".phase-tick")).toBeNull();
      view.rerender(<PhaseTickTrack><PhaseIndicatorLeft /></PhaseTickTrack>);
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier: 0 }));
      act(() => useGameStore.setState({ gameState: buildGameState({ phase: "PreCombatMain" }) }));
      media.matches = true;
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier: 1 }));
      act(() => useGameStore.setState({ gameState: buildGameState({ phase: "Draw" }) }));
      expect(animate).toHaveBeenCalledTimes(2);
    } finally {
      if (original) Object.defineProperty(HTMLElement.prototype, "animate", original);
      else Reflect.deleteProperty(HTMLElement.prototype, "animate");
    }
  });

  it("starts a flight where the tick was drawn after its widget is rescaled with no resize to observe", () => {
    vi.stubGlobal("matchMedia", () => Object.assign(new EventTarget(), { matches: false }));
    // A widget 200px wide drawn at `scale`: tiles keep their layout spots and are drawn scaled.
    let scale = 1;
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
      return this.hasAttribute("data-flex-zone") ? 200 : 20;
    });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      if (this.hasAttribute("data-flex-zone")) return new DOMRect(0, 0, 200 * scale, 50 * scale);
      const left = this.getAttribute("aria-label")?.includes("Draw step") ? 120 : 20;
      return new DOMRect(left * scale, 10 * scale, 40 * scale, 30 * scale);
    });
    const animate = vi.fn(() => ({ cancel: vi.fn() }));
    const original = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "animate");
    Object.defineProperty(HTMLElement.prototype, "animate", { configurable: true, value: animate });
    try {
      usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
      useGameStore.setState({ gameState: buildGameState({ phase: "Upkeep" }) });
      render(<div data-flex-zone="actionRail"><PhaseTickTrack><PhaseIndicatorLeft /></PhaseTickTrack></div>);
      // The rail is shrunk by a transform: nothing a ResizeObserver sees changes.
      scale = 0.5;
      act(() => useGameStore.setState({ gameState: buildGameState({ phase: "Draw" }) }));
      // The upkeep tile is now drawn at 20px (its centre, 40, at half size) and the draw tile at 70px:
      // the tick starts 50px left of its new tile, where it was last drawn, not 30px (the old scale).
      expect(animate).toHaveBeenLastCalledWith([
        { transform: "translate(-50px, 0px)" },
        expect.anything(),
        { transform: "translate(0, 0)" },
      ], expect.anything());
    } finally {
      if (original) Object.defineProperty(HTMLElement.prototype, "animate", original);
      else Reflect.deleteProperty(HTMLElement.prototype, "animate");
    }
  });

  it("reads no document-wide tile and starts no timer", () => {
    vi.useFakeTimers();
    try {
      useGameStore.setState({ gameState: buildGameState({ phase: "Draw" }) });
      const search = vi.spyOn(document, "querySelectorAll");
      const { container } = render(<PhaseTickTrack><PhaseIndicatorLeft /></PhaseTickTrack>);
      expect(container.querySelector(".phase-tick")).not.toBeNull();
      expect(vi.getTimerCount()).toBe(0);
      expect(search.mock.calls.filter(([selector]) => selector.includes("data-phase-current"))).toEqual([]);
    } finally {
      vi.useRealTimers();
    }
  });
});
