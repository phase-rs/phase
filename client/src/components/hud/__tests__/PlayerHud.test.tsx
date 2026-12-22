import { act, createRef } from "react";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState, TargetRef, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import {
  buildCopyTargetSlot,
  buildGameState,
  buildPlayers,
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  chooseTokenHostWaitingForFactory,
  copyRetargetWaitingForFactory,
  retargetChoiceWaitingForFactory,
  returnAsAuraTargetWaitingForFactory,
  targetSelectionWaitingForFactory,
} from "../../../test/factories/gameStateFactory.ts";
import { LIFE_BAR_MIN_HEIGHT } from "../../../hooks/useLifeBarFits.ts";
import { PlayerHud } from "../PlayerHud.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...(await importOriginal<Record<string, unknown>>()),
  dispatchAction: dispatchActionMock,
}));

/** The stacked plate on a portrait tablet (below `lg`, and wide enough for a
 *  life bar): the desktop mounts the slim bar instead. */
function useStackedPlate() {
  const width = window.innerWidth;
  beforeEach(() => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 820 });
  });
  afterEach(() => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
  });
}

describe("PlayerHud", () => {
  beforeEach(() => {
    // `useCanActForWaitingState` short-circuits on EITHER `gameMode === "spectate"`
    // OR `isSpectator`, and the two live in different module-singleton stores that
    // persist across tests in this file. Both are reset here, not only in
    // `afterEach`, so one spectator row cannot make every later seated row inert.
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    useGameStore.setState({ gameState: buildGameState(), gameMode: null, waitingFor: null });
  });

  afterEach(() => {
    cleanup();
  });

  it("renders local poison and speed as compact accessible badges", () => {
    const gameState = buildGameState();
    gameState.players[0].poison_counters = 8;
    gameState.players[0].speed = 3;

    act(() => {
      useGameStore.setState({ gameState });
    });

    render(<PlayerHud />);

    // Badges now use the custom GameplayTooltip (text rendered in the DOM)
    // rather than a native `title`; the aria-label stays on the badge element.
    expect(screen.getByLabelText("8 poison counters")).toBeInTheDocument();
    expect(screen.getByText("Poison counters: 8")).toBeInTheDocument();
    expect(screen.getByLabelText("Speed 3")).toBeInTheDocument();
    expect(screen.getByText("Speed: 3")).toBeInTheDocument();
    expect(screen.queryByText("Speed")).toBeNull();
  });

  it("hands its root to a ref and marks the Undo column for the action rail", () => {
    // ActionRailStatusRow measures this root and this column to keep its
    // status chips clear of the plate on short landscape screens (#11010).
    const ref = createRef<HTMLDivElement>();
    render(<PlayerHud ref={ref} />);

    expect(ref.current).toHaveAttribute("data-player-hud", "0");
    expect(ref.current?.querySelector("[data-player-hud-side-controls]")).not.toBeNull();
  });

  it("keeps the mode and Manual chips on the slim bar, not in its side controls", () => {
    render(<PlayerHud />);
    const bar = document.querySelector<HTMLElement>("[data-player-bar-layout]")!;
    expect(within(bar).getByRole("button", { name: /^Priority control:/ })).toBeInTheDocument();
    expect(within(bar).getByRole("button", { name: "Manual" })).toBeInTheDocument();
    const side = document.querySelector<HTMLElement>("[data-player-hud-side-controls]")!;
    expect(within(side).queryByRole("button", { name: "Manual" })).toBeNull();
  });

  describe("turn mark (CR 805.4a, CR 800.4j)", () => {
    const ACTIVE = "border-emerald-300/60";
    const plateClass = () => document.querySelector("[data-hud-plate]")!.className;
    const turnState = (active: number, derivedTurn: NonNullable<GameState["derived"]>["turn"]) =>
      buildGameState({
        turn_number: 5,
        active_player: active,
        players: buildPlayers([0, 1, 2, 3]),
        derived: { turn: derivedTurn },
      });

    it("marks the plate on a teammate's shared team turn", () => {
      useGameStore.setState({ gameState: turnState(1, { owner: { type: "Team", data: [0, 1] } }) });
      render(<PlayerHud />);
      expect(plateClass()).toContain(ACTIVE);
    });

    it("marks nobody while a beginning-of-game ability is offered (CR 103.6)", () => {
      // Captured shape: the engine begins turn 1 at the starter but publishes no
      // `turn` view (derived_views.rs `turn_view`, mulligan.rs begin-game test)
      // and still writes `pass_destination`: the omitted view says "not yet".
      const gameState = buildGameState({
        turn_number: 1,
        active_player: 0,
        players: buildPlayers([0, 1]),
        derived: { pass_destination: null },
      });
      useGameStore.setState({
        gameState,
        waitingFor: { type: "OptionalEffectChoice", data: { player: 0, source_id: 1 } },
      });
      render(<PlayerHud />);
      expect(plateClass()).not.toContain(ACTIVE);
    });

    it("marks nobody when a payload carries no derived views, whatever active_player says", () => {
      useGameStore.setState({
        gameState: buildGameState({
          turn_number: 1, active_player: 0, players: buildPlayers([0, 1]), derived: {},
        }),
        waitingFor: { type: "OptionalEffectChoice", data: { player: 0, source_id: 1 } },
      });
      render(<PlayerHud />);
      expect(plateClass()).not.toContain(ACTIVE);
    });

    it("leaves the plate unmarked on the opposing team's turn and on a turn with no owner", () => {
      useGameStore.setState({ gameState: turnState(2, { owner: { type: "Team", data: [2, 3] } }) });
      const { unmount } = render(<PlayerHud />);
      expect(plateClass()).not.toContain(ACTIVE);
      unmount();

      // The departed seat 0 is still `active_player`; the engine says nobody owns the turn.
      useGameStore.setState({ gameState: turnState(0, { owner: null }) });
      render(<PlayerHud />);
      expect(plateClass()).not.toContain(ACTIVE);
    });
  });

  const SEVENTEEN_OF_20 = {
    tier: "High" as const,
    bar: { starting: 20, filled: 17, layer: 0, layer_filled: 0, surplus: 0 },
  };

  describe("life bar hide threshold (Howard 2026-12-06)", () => {
    // Height alone is the fixture: below the compact-height limit a desktop-wide
    // window draws the stacked plate, the only HUD whose life bar this threshold hides.
    const originalHeight = window.innerHeight;
    afterEach(() => {
      Object.defineProperty(window, "innerHeight", { configurable: true, value: originalHeight });
    });
    const renderAt = (height: number) => {
      Object.defineProperty(window, "innerHeight", { configurable: true, value: height });
      useGameStore.setState({
        gameState: buildGameState({
          turn_number: 5,
          players: buildPlayers([{ id: 0, life: 17 }, { id: 1, life: 20 }]),
          derived: { life_projections: { "0": SEVENTEEN_OF_20 } },
        }),
      });
      return render(<PlayerHud />);
    };

    it("draws the plate's bar at the first clean height", () => {
      const { container } = renderAt(LIFE_BAR_MIN_HEIGHT);
      expect(container.querySelector("[data-hud-plate] [data-life-bar]")).not.toBeNull();
    });

    it("hides the plate's bar one pixel below it and keeps the name row and number", () => {
      const { container } = renderAt(LIFE_BAR_MIN_HEIGHT - 1);
      expect(container.querySelector("[data-life-bar]")).toBeNull();
      expect(container.querySelector("[data-hud-plate]")?.textContent).toContain("17");
    });
  });

  describe("a seat with no bar reserves no bar space (mounted, with the rail and phase chip)", () => {
    useStackedPlate();
    const states = {
      "an infinite total": { players: [{ id: 0, life: 17 }, { id: 1, life: 20 }], derived: { life_magnitude: { "0": "Unbounded" as const }, life_projections: { "0": { tier: "High" as const } } } },
      "no published starting total": { players: [{ id: 0, life: 17 }, { id: 1, life: 20 }], derived: {} },
    };
    for (const [name, { players, derived }] of Object.entries(states)) {
      it(`${name}: no bar, no bar row, no bar minimum width`, () => {
        useGameStore.setState({
          gameState: buildGameState({ turn_number: 5, players: buildPlayers(players), derived }),
        });
        const { container } = render(<PlayerHud />);
        const plate = container.querySelector("[data-hud-plate]")!;
        expect(plate.querySelector("[data-life-bar]")).toBeNull();
        expect(plate.querySelector("[data-hud-name-row]")).toHaveClass("justify-center");
        expect(plate.querySelector(":scope > div > div.w-full.min-w-0:empty")).toBeNull();
        expect(container.querySelector("[data-player-hud-side-controls]")).not.toBeNull();
      });
    }

    it("a seat with a bar spreads its name row over it (control case)", () => {
      useGameStore.setState({
        gameState: buildGameState({
          turn_number: 5,
          players: buildPlayers([{ id: 0, life: 17 }, { id: 1, life: 20 }]),
          derived: { life_projections: { "0": SEVENTEEN_OF_20 } },
        }),
      });
      const { container } = render(<PlayerHud />);
      expect(container.querySelector("[data-hud-plate] [data-life-bar]")).not.toBeNull();
      expect(container.querySelector("[data-hud-name-row]")).toHaveClass("justify-between");
    });
  });

  describe("the stacked plate", () => {
    useStackedPlate();

    it("prints no step-and-turn line: the action rail's phase chip names the step", () => {
      useGameStore.setState({
        gameState: buildGameState({ turn_number: 5, phase: "PreCombatMain" }),
      });
      const { container } = render(<PlayerHud />);
      // The plate itself is up, so the absence below is not an empty render.
      expect(container.querySelector("[data-hud-plate]")).not.toBeNull();
      expect(container).not.toHaveTextContent("Main 1");
      expect(container).not.toHaveTextContent("Your turn");
    });
  });

  describe("2HG with the other side eliminated (engine projection: living side only)", () => {
    useStackedPlate();
    // life_views / shared_life_members publish living seats only, so the departed
    // side has no shared_life entry; its life projection is a tier with no bar.
    const sideGone = () => buildGameState({
      turn_number: 6,
      // The engine sums the members' own life fields into the pool (players.rs life_fields_total,
      // derived_views.rs life_views), so unequal shares that add up to the published 22.
      players: buildPlayers([{ id: 0, life: 9 }, { id: 1, life: 13 }, { id: 2, life: 0 }, { id: 3, life: 0 }]),
      eliminated_players: [2, 3],
      derived: {
        pass_destination: null,
        shared_life: [{ current: 22, starting: 30, members: [0, 1] }],
        starting_life: null,
        life_projections: {
          "0": { tier: "High", bar: { starting: 30, filled: 22, layer: 0, layer_filled: 0, surplus: 0 } },
          "1": { tier: "High", bar: { starting: 30, filled: 22, layer: 0, layer_filled: 0, surplus: 0 } },
          "2": { tier: "Low" },
          "3": { tier: "Low" },
        },
      } as never,
    });

    it("a surviving seat draws the side's 22 of 30 as a 73.33% bar", () => {
      useGameStore.setState({ gameState: sideGone() });
      const { container } = render(<PlayerHud />);
      const now = container.querySelector<HTMLElement>("[data-hud-plate] .life-bar-now");
      expect(now?.style.width).toMatch(/^73\.33/);
      expect(within(container.querySelector("[data-hud-plate]") as HTMLElement).getByText("22")).toBeInTheDocument();
    });

    it("a departed seat's own plate draws no bar and keeps its red number", () => {
      useMultiplayerStore.setState({ activePlayerId: 2, isSpectator: false });
      // An online table takes its seat off the wire, so the plate is the departed seat 2's.
      useGameStore.setState({ gameMode: "online", gameState: sideGone() });
      const { container } = render(<PlayerHud />);
      const plate = container.querySelector("[data-hud-plate]")!;
      expect(plate.querySelector("[data-life-bar]")).toBeNull();
      expect(plate.querySelector("[data-hud-name-row]")).toHaveClass("justify-center");
      // getByText throws when the number is missing, so removing it cannot pass.
      const number = within(plate as HTMLElement).getByText("0");
      expect(number.closest("[class*='text-red-400']")).not.toBeNull();
    });
  });

  it("draws the slim bar's life bar only when the engine published a starting total", () => {
    const players = buildPlayers([{ id: 0, life: 17 }, { id: 1, life: 20 }]);
    useGameStore.setState({
      gameState: buildGameState({ players, derived: { life_projections: { "0": SEVENTEEN_OF_20 } } }),
    });
    render(<PlayerHud />);
    expect(document.querySelector("[data-player-bar-layout] [data-life-bar]")).not.toBeNull();
    act(() => useGameStore.setState({ gameState: buildGameState({ players, derived: {} }) }));
    expect(document.querySelector("[data-life-bar]")).toBeNull();
  });

  it("puts every phase tile in the docked bar, with the current one named", () => {
    // The desktop slim bar replaces the stacked label/tiles/plate: one 50px row
    // with the tiles between the life block and the plate's content. The amber
    // tick follows the same `data-phase-current` marker as before.
    useGameStore.setState({ gameState: buildGameState({ derived: { turn: { owner: { type: "Individual", data: 0 } } } }) });
    render(<PlayerHud />);

    const bar = document.querySelector<HTMLElement>("[data-hud-plate]");
    expect(bar).not.toBeNull();
    expect(bar).toHaveClass("h-[54px]", "rounded-[10px]");

    const tiles = screen.getByTestId("bar-phase-tiles");
    expect(within(tiles).getAllByRole("button", { name: /^Phase stop:/ })).toHaveLength(11);

    const current = within(tiles).getByRole("button", { name: /First main phase/ });
    expect(current).toHaveAttribute("data-phase-current", "true");
    expect(current).toHaveTextContent("Main 1");
    expect(current).toHaveClass("h-7");

    // The bar mounts its tiles twice (all, or the current one alone). Only the
    // arrangement on screen owns the tick.
    expect(document.querySelectorAll("[data-phase-current]")).toHaveLength(2);
    expect(document.querySelectorAll(".phase-tick")).toHaveLength(1);
    expect(current.querySelector(".phase-tick")).not.toBeNull();

    // The turn-owner line is the bar's own block, and no step name lives on it.
    expect(bar).toHaveTextContent("Your turn");
    expect(bar).not.toHaveTextContent("Main 1 ·");
    // The old floating row and its three groups are gone on the normal desktop.
    expect(screen.queryByTestId("hud-phase-row")).toBeNull();
  });

  it("brings the badges back inline when a new board needs less room", () => {
    const gameState = buildGameState();
    gameState.players[0].speed = 3;
    act(() => useGameStore.setState({ gameState }));
    render(<PlayerHud />);
    const bar = () => document.querySelector("[data-player-bar-layout]")!;
    // Neither the tiles nor the trailing row fits until the badge is gone.
    let crowded = true;
    const scrollWidth = vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockImplementation(function (this: HTMLElement) {
      return crowded && this.matches("[data-hud-bar-content], [data-hud-bar-trailing]") ? 300 : 0;
    });
    const clientWidth = vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(200);
    act(() => useGameStore.setState({ gameState: { ...gameState } }));
    act(() => {
      window.dispatchEvent(new Event("resize"));
    });
    expect(bar()).toHaveAttribute("data-player-bar-layout", "collapsed");

    // A new board while the popover is open must not close it.
    const more = screen.getByRole("button", { name: "Show more bar details" });
    fireEvent.click(more);
    act(() => useGameStore.setState({ gameState: { ...gameState } }));
    expect(screen.getByLabelText("Speed 3")).toBeInTheDocument();
    fireEvent.click(more);
    expect(bar()).toHaveAttribute("data-player-bar-layout", "collapsed");

    // The badge goes with no resize and no popover.
    crowded = false;
    const players = gameState.players.map((player, seat) => (seat === 0 ? { ...player, speed: 0 } : player));
    act(() => useGameStore.setState({ gameState: { ...gameState, players } }));
    expect(bar()).toHaveAttribute("data-player-bar-layout", "full");
    scrollWidth.mockRestore();
    clientWidth.mockRestore();
  });

  it("recovers after a resize takes the open details popover away", () => {
    const gameState = buildGameState();
    gameState.players[0].speed = 3;
    act(() => useGameStore.setState({ gameState }));
    render(<PlayerHud />);
    const bar = () => document.querySelector("[data-player-bar-layout]")!;
    let crowded = true;
    const scrollWidth = vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockImplementation(function (this: HTMLElement) {
      return crowded && this.matches("[data-hud-bar-content], [data-hud-bar-trailing]") ? 300 : 0;
    });
    const clientWidth = vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(200);
    const resize = () => act(() => {
      window.dispatchEvent(new Event("resize"));
    });
    resize();
    fireEvent.click(screen.getByRole("button", { name: "Show more bar details" }));
    expect(screen.getByRole("menu")).toBeInTheDocument();

    // Widened with the popover open: the panel goes with its trigger.
    crowded = false;
    resize();
    expect(bar()).toHaveAttribute("data-player-bar-layout", "full");
    expect(screen.queryByRole("menu")).toBeNull();

    // Collapsed again, and the badge goes with no resize: the bar still widens.
    crowded = true;
    resize();
    expect(bar()).toHaveAttribute("data-player-bar-layout", "collapsed");
    crowded = false;
    const players = gameState.players.map((player, seat) => (seat === 0 ? { ...player, speed: 0 } : player));
    act(() => useGameStore.setState({ gameState: { ...gameState, players } }));
    expect(bar()).toHaveAttribute("data-player-bar-layout", "full");
    scrollWidth.mockRestore();
    clientWidth.mockRestore();
  });

  it("floats life changes from the docked bar's own number", () => {
    render(<PlayerHud />);
    expect(document.querySelector('[data-hud-plate] [data-life-pop-host="0"]')).not.toBeNull();
  });

  it("gives the phase tiles' room back first, then moves the badges into the bar popover", () => {
    const gameState = buildGameState();
    gameState.players[0].speed = 3;
    act(() => useGameStore.setState({ gameState }));
    render(<PlayerHud />);
    expect(screen.getByLabelText("Speed 3")).toBeInTheDocument();

    // happy-dom lays nothing out, so stand in for a slot narrower than the row
    // the bar can render. A resize is the input that resets the measured ladder,
    // exactly as a window resize or a log toggle would. The row's overflow
    // depends on the chosen arrangement, like the real one: the tiles do not
    // fit, the current step alone does.
    const content = document.querySelector<HTMLElement>("[data-hud-bar-content]");
    expect(content).not.toBeNull();
    Object.defineProperty(content!, "clientWidth", { configurable: true, value: 206 });
    Object.defineProperty(content!, "scrollWidth", {
      configurable: true,
      get: () => (document.querySelector('[data-player-bar-layout="full"]') ? 300 : 180),
    });
    act(() => {
      window.dispatchEvent(new Event("resize"));
    });

    // The tiles cannot all fit, but the row still can: the current step alone
    // stays, and the badges stay inline.
    expect(document.querySelector("[data-player-bar-layout]")).toHaveAttribute(
      "data-player-bar-layout",
      "compact",
    );
    expect(screen.getByLabelText("Speed 3")).toBeInTheDocument();

    // Now the trailing row itself cannot fit either: it moves into the popover
    // rather than being clipped away.
    const trailing = document.querySelector<HTMLElement>("[data-hud-bar-trailing]");
    expect(trailing).not.toBeNull();
    Object.defineProperty(trailing!, "clientWidth", { configurable: true, value: 40 });
    Object.defineProperty(trailing!, "scrollWidth", { configurable: true, value: 160 });
    act(() => useGameStore.setState({ gameState: { ...gameState } }));

    expect(document.querySelector("[data-player-bar-layout]")).toHaveAttribute(
      "data-player-bar-layout",
      "collapsed",
    );
    expect(screen.queryByLabelText("Speed 3")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Show more bar details" }));
    expect(screen.getByLabelText("Speed 3")).toBeInTheDocument();
    // The phase stops travel with it, so no stop became unreachable.
    expect(
      within(screen.getByTestId("bar-phase-stops")).getAllByRole("button", {
        name: /^Phase stop:/,
      }),
    ).toHaveLength(11);
  });

  it("fills the turn owner's identity block with the seat colour on their own turn", () => {
    useGameStore.setState({ gameState: buildGameState({ active_player: 0, derived: { turn: { owner: { type: "Individual", data: 0 } } } }) });
    render(<PlayerHud />);

    const identity = document.querySelector<HTMLElement>("[data-hud-target]");
    expect(identity).toHaveAttribute("data-turn-active", "true");
    // The plate's own text is forced light so the seat colour never hides the life.
    expect(identity?.style.color).not.toBe("");
    expect(screen.getByTestId("bar-turn-owner")).toHaveClass("text-white");
  });

  it("hides local zero poison counters", () => {
    render(<PlayerHud />);

    expect(screen.queryByText(/Poison counters:/)).toBeNull();
  });

  it("renders local Next Up badge only for the next actual turn", () => {
    act(() => {
      useGameStore.setState({
        gameState: buildGameState({
          derived: {
            turn_order: [
              { player: 0, slot_index: 1, turns_from_now: 1, turn_number: 2 },
              { player: 0, slot_index: 2, turns_from_now: 2, turn_number: 3 },
            ],
          },
        }),
      });
    });

    render(<PlayerHud />);

    expect(screen.getByTitle("This player's turn is next.")).toHaveTextContent("Next Up");
  });

  // ── The player-target affordance: one authority + one actor gate ──────────
  //
  // `isValidTarget` is now
  // `useCanActForWaitingState() && getWaitingForPlayerChoiceIds(waitingFor).includes(playerId)`.
  // The target control (`[data-hud-target]`: the slim bar's avatar-and-life
  // cluster, or the stacked plate) is a `<button>` when it has an `onClick` and
  // a `<div>` otherwise, so its tagName reads `isValidTarget` directly.
  describe("player-target affordance", () => {
    const plateTag = () => document.querySelector("[data-hud-target]")?.tagName;

    function mount(waitingFor: WaitingFor, gameState: GameState = buildGameState()) {
      const dispatch = dispatchActionMock.mockClear();
      act(() => {
        useGameStore.setState({ gameState, waitingFor });
      });
      render(<PlayerHud />);
      return { dispatch };
    }

    const legal = (players: number[]): TargetRef[] => players.map((p) => ({ Player: p }));

    function targetSelection(players: number[], forPlayer = 0) {
      return targetSelectionWaitingForFactory
        .withData({
          selection: buildTargetSelectionProgress({ current_legal_targets: legal(players) }),
          target_slots: [buildTargetSelectionSlot({ legal_targets: legal(players) })],
        })
        .forPlayer(forPlayer)
        .build();
    }

    // V6 — one row per distinct `case` body in the authority. The
    // `TargetSelection` / `TriggerTargetSelection` body is one shared arm and is
    // covered by the seated reach guard in the spectator block below.

    // CR 707.10c: the copy's controller retargets the slot the engine is asking
    // about, so the offer must follow `current_slot`.
    it("offers the seat for CopyRetarget's current slot", () => {
      const { dispatch } = mount(
        copyRetargetWaitingForFactory
          .withData({
            current_slot: 1,
            target_slots: [
              buildCopyTargetSlot({ legal_alternatives: legal([1]) }),
              buildCopyTargetSlot({ legal_alternatives: legal([0]) }),
            ],
          })
          .forPlayer(0)
          .build(),
      );

      expect(plateTag()).toBe("BUTTON");
      fireEvent.click(document.querySelector("[data-hud-target]")!);
      expect(dispatch).toHaveBeenCalledWith({
        type: "ChooseTarget",
        data: { target: { Player: 0 } },
      });
    });

    // CR 115.7: a single-target retarget (Bolt Bend, Misdirection) is answered by a
    // HUD click.
    it("offers the seat for RetargetChoice(Single)", () => {
      const { dispatch } = mount(
        retargetChoiceWaitingForFactory
          .withData({ scope: { type: "Single" }, legal_new_targets: legal([0]) })
          .forPlayer(0)
          .build(),
      );

      expect(plateTag()).toBe("BUTTON");
      fireEvent.click(document.querySelector("[data-hud-target]")!);
      expect(dispatch).toHaveBeenCalledWith({
        type: "ChooseTarget",
        data: { target: { Player: 0 } },
      });
    });

    // CR 303.4: an Aura enters attached to an object OR a player, so a Curse can
    // name this seat as its host.
    it("offers the seat for ReturnAsAuraTarget", () => {
      const { dispatch } = mount(
        returnAsAuraTargetWaitingForFactory
          .withData({ legal_targets: legal([0]) })
          .forPlayer(0)
          .build(),
      );

      expect(plateTag()).toBe("BUTTON");
      fireEvent.click(document.querySelector("[data-hud-target]")!);
      expect(dispatch).toHaveBeenCalledWith({
        type: "ChooseTarget",
        data: { target: { Player: 0 } },
      });
    });

    // Digital-only Alchemy (no CR entry): a batch boon's "one of them" host
    // pick names this seat, so clicking it answers with the player host and
    // resolution resumes.
    it("offers the seat for ChooseTokenHost", () => {
      const { dispatch } = mount(
        chooseTokenHostWaitingForFactory
          .withData({ legal_targets: legal([0]) })
          .forPlayer(0)
          .build(),
      );

      expect(plateTag()).toBe("BUTTON");
      fireEvent.click(document.querySelector("[data-hud-target]")!);
      expect(dispatch).toHaveBeenCalledWith({
        type: "ChooseTarget",
        data: { target: { Player: 0 } },
      });
    });

    // CR 608.2d + CR 115.10a: a single-pick resolution choice ("a creature or
    // player", no "target") is answered by a HUD click; the identical payload as a
    // multi-pick selection (no `max`) keeps its modal, so the seat stays inert.
    it("offers the seat for a single-pick ChooseObjectsSelection", () => {
      const { dispatch } = mount({
        type: "ChooseObjectsSelection",
        data: { player: 0, eligible: legal([0]), min: 1, max: 1 },
      });

      expect(plateTag()).toBe("BUTTON");
      fireEvent.click(document.querySelector("[data-hud-target]")!);
      expect(dispatch).toHaveBeenCalledWith({
        type: "ChooseTarget",
        data: { target: { Player: 0 } },
      });
    });

    it("does not offer the seat for a multi-pick ChooseObjectsSelection", () => {
      const { dispatch } = mount({
        type: "ChooseObjectsSelection",
        data: { player: 0, eligible: legal([0]), min: 1 },
      });

      expect(plateTag()).toBe("DIV");
      fireEvent.click(document.querySelector("[data-hud-target]")!);
      expect(dispatch).not.toHaveBeenCalled();
    });

    // The negative sibling of the shared TargetSelection arm: the engine offers a
    // DIFFERENT seat, so this HUD stays inert.
    it("does not offer the seat when the engine names a different player", () => {
      const { dispatch } = mount(targetSelection([1]));

      expect(plateTag()).toBe("DIV");
      fireEvent.click(document.querySelector("[data-hud-target]")!);
      expect(dispatch).not.toHaveBeenCalled();
    });

    // V7 — the fix. `dispatch.ts` silently refuses a spectator's action, so
    // offering the affordance at all is a false live-looking control.
    it("gives a spectating client no affordance, and the seated client the same fixture as a reach guard", () => {
      const seated = mount(targetSelection([0]));
      expect(plateTag()).toBe("BUTTON");
      fireEvent.click(document.querySelector("[data-hud-target]")!);
      expect(seated.dispatch).toHaveBeenCalledWith({
        type: "ChooseTarget",
        data: { target: { Player: 0 } },
      });
      cleanup();

      const dispatch = dispatchActionMock.mockClear();
      act(() => {
        useMultiplayerStore.setState({ isSpectator: true });
        useGameStore.setState({
          gameMode: "spectate",
          gameState: buildGameState(),
          waitingFor: targetSelection([0]),
        });
      });
      render(<PlayerHud />);

      expect(plateTag()).toBe("DIV");
      fireEvent.click(document.querySelector("[data-hud-target]")!);
      expect(dispatch).not.toHaveBeenCalled();
    });

    // The multiplayer-spectator shape the old inline gate also missed: a
    // spectator whose `gameMode` is still null but whose seat is spectating.
    it("gives an isSpectator client no affordance even when gameMode is null", () => {
      act(() => {
        useMultiplayerStore.setState({ isSpectator: true });
      });
      const { dispatch } = mount(targetSelection([0]));

      expect(plateTag()).toBe("DIV");
      expect(dispatch).not.toHaveBeenCalled();
    });

    // V12 — CR 723.1 turn control (a player controls another player for that
    // player's whole turn), and CR 723.3: only control of the player changes —
    // a controlled player is still the active player. So
    // `useCanActForWaitingState` resolves the REAL
    // seat (`usePlayerId`), the membership test resolves the RENDERED seat
    // (`usePerspectivePlayerId`), and under `turn_decision_controller` these are
    // two different players. Both rows assert the rendered seat so a future
    // change to `usePerspectivePlayerId` cannot make them pass for the wrong
    // reason.
    describe("under a turn-control effect (CR 723.1 / CR 723.3)", () => {
      const turnControlState = () =>
        buildGameState({ turn_decision_controller: 0, active_player: 1 });

      it("offers the piloted seat when the engine names it", () => {
        // Real seat 0 pilots seat 1's turn, so this HUD renders seat 1. The
        // prompt is addressed to seat 0 (`data.player`) and offers seat 1.
        const { dispatch } = mount(targetSelection([1], 0), turnControlState());

        expect(document.querySelector("[data-player-hud]")?.getAttribute("data-player-hud"))
          .toBe("1");
        expect(plateTag()).toBe("BUTTON");
        fireEvent.click(document.querySelector("[data-hud-target]")!);
        expect(dispatch).toHaveBeenCalledWith({
          type: "ChooseTarget",
          data: { target: { Player: 1 } },
        });
      });

      it("stays inert when the engine names the real seat this HUD does not render", () => {
        const { dispatch } = mount(targetSelection([0], 0), turnControlState());

        expect(document.querySelector("[data-player-hud]")?.getAttribute("data-player-hud"))
          .toBe("1");
        expect(plateTag()).toBe("DIV");
        fireEvent.click(document.querySelector("[data-hud-target]")!);
        expect(dispatch).not.toHaveBeenCalled();
      });
    });
  });
});
