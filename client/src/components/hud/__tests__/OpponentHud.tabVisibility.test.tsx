import { act } from "react";
import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameState } from "../../../adapter/types.ts";
import { OpponentHud } from "../OpponentHud.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";

function makePlayer(id: number) {
  return {
    id,
    life: 20,
    poison_counters: 0,
    mana_pool: { mana: [] },
    library: [],
    hand: [],
    graveyard: [],
    has_drawn_this_turn: false,
    lands_played_this_turn: 0,
    turns_taken: 0,
  };
}

function createState(overrides: Partial<GameState> = {}): GameState {
  return {
    turn_number: 1,
    active_player: 0,
    phase: "PreCombatMain",
    players: [makePlayer(0), makePlayer(1)],
    priority_player: 0,
    objects: {},
    next_object_id: 1,
    battlefield: [],
    stack: [],
    exile: [],
    rng_seed: 1,
    combat: null,
    waiting_for: { type: "Priority", data: { player: 0 } },
    has_pending_cast: false,
    lands_played_this_turn: 0,
    max_lands_per_turn: 1,
    priority_pass_count: 0,
    pending_replacement: null,
    layers_dirty: false,
    next_timestamp: 1,
    seat_order: [0, 1],
    format_config: {
      format: "Standard",
      starting_life: 20,
      min_players: 2,
      max_players: 2,
      deck_size: { type: "Minimum", data: 60 },
      singleton: false,
      command_zone: false,
      commander_damage_threshold: null,
      poison_counter_threshold: 10,
      range_of_influence: null,
      team_based: false,
      sideboard_policy: { type: "Limited", data: 15 },
      default_deck_copy_limit: { type: "UpTo", data: 4 },
      uses_commander: false,

      allow_debug_actions: false,
    },
    eliminated_players: [],
    ...overrides,
  };
}

const observers: IntersectionObserverCallback[] = [];

/** Report every observed tab as this much in view. */
function inView(intersectionRatio: number) {
  act(() => {
    for (const notify of observers) notify([{ intersectionRatio } as IntersectionObserverEntry], {} as IntersectionObserver);
  });
}

describe("phone tab badge row visibility", () => {
  beforeEach(() => {
    observers.length = 0;
    vi.stubGlobal("IntersectionObserver", class {
      constructor(callback: IntersectionObserverCallback) { observers.push(callback); }
      observe() {}
      disconnect() {}
    });
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query.includes("pointer: coarse"), media: query,
      addEventListener() {}, removeEventListener() {},
    }));
    localStorage.clear();
    useMultiplayerStore.setState({ activePlayerId: 0 });
    usePreferencesStore.setState({ followActiveOpponent: false });
    useUiStore.setState({ focusedOpponent: 1 });
    useGameStore.setState({ gameState: createState({ players: [0, 1, 2].map(makePlayer), seat_order: [0, 1, 2], city_blessing: [1, 2] } as Partial<GameState>) });
  });

  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
  });

  it("gives a tab the row when it reports a hair under fully in view", () => {
    render(<OpponentHud />);
    inView(0.995);
    expect(document.querySelectorAll("[data-hud-tab-badges]")).toHaveLength(2);
  });

  it("keeps the badges inside a tab that is clipped", () => {
    render(<OpponentHud />);
    inView(0.97);
    expect(document.querySelectorAll("[data-hud-tab-badges]")).toHaveLength(0);
  });
});
