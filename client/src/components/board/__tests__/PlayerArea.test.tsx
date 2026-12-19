import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import {
  buildCommanderGameObject,
  buildObjectMap,
} from "../../../test/factories/gameObjectFactory.ts";
import {
  buildCommanderFormatConfig,
  buildFormatConfig,
  buildGameState,
  buildPlayer,
} from "../../../test/factories/gameStateFactory.ts";
import { PlayerArea } from "../PlayerArea.tsx";

vi.mock("../../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: null, isLoading: false }),
}));

describe("PlayerArea", () => {
  beforeEach(() => {
    const commander = buildCommanderGameObject({
      owner: 1,
      controller: 1,
      name: "Opponent Commander",
    });

    useGameStore.setState({
      gameState: buildGameState({
        players: [
          buildPlayer({ id: 0, life: 40 }),
          buildPlayer({ id: 1, life: 40 }),
        ],
        objects: buildObjectMap(commander),
        next_object_id: 102,
        next_timestamp: 2,
        format_config: buildCommanderFormatConfig(),
        command_zone: [commander.id],
        commander_damage: [],
      }),
      legalActions: [],
      spellCosts: {},
    });
  });

  afterEach(() => {
    cleanup();
  });

  it("marks the turn owner's area with a seat-colour glow and dims the others", () => {
    const state = useGameStore.getState().gameState!;
    useGameStore.setState({ gameState: { ...state, active_player: 1, turn_number: 3, derived: { turn: { owner: { type: "Individual" as const, data: 1 } } } } });

    const { rerender } = render(<PlayerArea playerId={1} mode="focused" />);
    const active = document.querySelector<HTMLElement>('[data-testid="player-area-1"]')!;
    expect(active).toHaveAttribute("data-turn-active", "true");
    expect(active.style.boxShadow).toContain("inset 0 0 34px 6px");
    expect(active.className).not.toContain("opacity-[0.82]");

    rerender(<PlayerArea playerId={0} mode="focused" />);
    const idle = document.querySelector<HTMLElement>('[data-testid="player-area-0"]')!;
    expect(idle).not.toHaveAttribute("data-turn-active");
    expect(idle.style.boxShadow).toBe("");
    expect(idle.className).toContain("opacity-[0.82]");
  });

  it("puts no glow on the viewer's own area, which the hand reaches up over", () => {
    const state = useGameStore.getState().gameState!;
    useGameStore.setState({ gameState: { ...state, active_player: 0, turn_number: 3, derived: { turn: { owner: { type: "Individual" as const, data: 0 } } } } });

    render(<PlayerArea playerId={0} mode="full" />);
    const own = document.querySelector<HTMLElement>('[data-testid="player-area-0"]')!;
    expect(own).toHaveAttribute("data-turn-active", "true");
    expect(own.style.boxShadow).toBe("");
  });

  it("dims nothing before the first turn", () => {
    const state = useGameStore.getState().gameState!;
    useGameStore.setState({ gameState: { ...state, turn_number: 0 } });

    render(<PlayerArea playerId={0} mode="focused" />);

    const area = document.querySelector<HTMLElement>('[data-testid="player-area-0"]')!;
    expect(area.className).not.toContain("opacity-[0.82]");
  });

  it("renders an opponent commander as a command-zone card", () => {
    const { container } = render(<PlayerArea playerId={1} mode="focused" />);

    expect(
      container.querySelector('button[title="Commander: Opponent Commander"]'),
    ).toBeInTheDocument();
  });

  it("leaves the viewer's own command cell empty only when the page draws the commander in the rail", () => {
    const commander = buildCommanderGameObject({
      owner: 0,
      controller: 0,
      name: "Own Commander",
    });
    useGameStore.setState({
      gameState: buildGameState({
        players: [
          buildPlayer({ id: 0, life: 40 }),
          buildPlayer({ id: 1, life: 40 }),
        ],
        objects: buildObjectMap(commander),
        next_object_id: 102,
        next_timestamp: 2,
        format_config: buildCommanderFormatConfig(),
        command_zone: [commander.id],
        commander_damage: [],
      }),
      legalActions: [],
      spellCosts: {},
    });

    const { container, rerender } = render(<PlayerArea playerId={0} mode="full" />);
    expect(container.querySelector("[data-command-dock]")).not.toBeNull();

    rerender(<PlayerArea playerId={0} mode="full" commandInRail />);
    expect(container.querySelector("[data-command-dock]")).toBeNull();
  });

  it("renders command-zone commanders without commander damage", () => {
    const commander = buildCommanderGameObject({
      owner: 1,
      controller: 1,
      name: "Opponent Commander",
    });

    useGameStore.setState({
      gameState: buildGameState({
        players: [
          buildPlayer({ id: 0, life: 40 }),
          buildPlayer({ id: 1, life: 40 }),
        ],
        objects: buildObjectMap(commander),
        next_object_id: 102,
        next_timestamp: 2,
        format_config: buildFormatConfig({
          format: "TinyLeaders",
          starting_life: 20,
          min_players: 2,
          max_players: 2,
          deck_size: { type: "Exactly", data: 50 },
          singleton: true,
          command_zone: true,
          commander_damage_threshold: null,
          range_of_influence: null,
          team_based: false,
          uses_commander: false,
          allow_debug_actions: false,
        }),
        command_zone: [commander.id],
        commander_damage: [],
      }),
      legalActions: [],
      spellCosts: {},
    });

    const { container } = render(<PlayerArea playerId={1} mode="focused" />);

    expect(
      container.querySelector('button[title="Commander: Opponent Commander"]'),
    ).toBeInTheDocument();
    expect(container.querySelector('[data-testid="commander-damage-1"]')).toBeNull();
  });
});
