import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import {
  buildFormatConfig,
  buildGameState,
  buildPlayers,
} from "../../../test/factories/gameStateFactory.ts";
import { OpponentHud } from "../../hud/OpponentHud.tsx";
import { CompactStrip } from "../CompactStrip.tsx";
import { OpponentSeatHeader } from "../OpponentSeatHeader.tsx";
import { OpponentSeatPane } from "../OpponentSeatPane.tsx";

// Two-Headed Giant, viewed from seat 0. Teams are [0, 1] and [2, 3]; seat 1 is
// the viewer's teammate.
function teamTurn(active: number, team: number[]) {
  return buildGameState({
    turn_number: 5,
    active_player: active,
    players: buildPlayers([0, 1, 2, 3]),
    seat_order: [0, 1, 2, 3],
    format_config: buildFormatConfig({ format: "TwoHeadedGiant", team_based: true }),
    derived: { turn: { owner: { type: "Team", data: team } }, pass_destination: null },
  });
}

/** Whether the surface draws any of the tone's turn classes. */
function draws(surface: Element | null, cls: string): boolean {
  if (!surface) throw new Error("surface not mounted");
  return [surface, ...surface.querySelectorAll("*")].some((node) => node.classList.contains(cls));
}

const EMPTY_VIEW = { creatures: [], lands: [], support: [], planeswalkers: [], other: [] };

const SURFACES = [
  {
    name: "opponent tab",
    mount: () => render(<OpponentHud />),
    find: (seat: number) => document.querySelector(`button[data-player-hud="${seat}"]`),
    emerald: "border-emerald-300/70",
    rose: "border-rose-300/70",
  },
  {
    name: "split-view header",
    mount: () => render(<>{[1, 2, 3].map((seat) => <OpponentSeatHeader key={seat} playerId={seat} />)}</>),
    find: (seat: number) => document.querySelector(`[data-testid="opponent-seat-header-${seat}"]`),
    emerald: "border-emerald-300/70",
    rose: "border-rose-300/70",
  },
  {
    name: "split-view pane",
    mount: () => render(
      <>
        {[1, 2, 3].map((seat) => (
          <OpponentSeatPane key={seat} playerId={seat} battlefieldView={EMPTY_VIEW} onViewZone={() => {}} />
        ))}
      </>,
    ),
    find: (seat: number) => document.querySelector(`[data-testid="opponent-seat-pane-${seat}"]`),
    emerald: "bg-emerald-950/30",
    rose: "bg-rose-950/30",
  },
  {
    name: "compact strip",
    mount: () => render(<>{[1, 2, 3].map((seat) => <CompactStrip key={seat} playerId={seat} />)}</>),
    find: (seat: number) => document.querySelector(`[data-testid="compact-strip-${seat}"]`),
    emerald: "bg-emerald-400",
    rose: "bg-red-400",
  },
];

describe("team turn mark on opponent surfaces (CR 805.4a)", () => {
  beforeEach(() => {
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    useGameStore.setState({ gameMode: null });
    usePreferencesStore.setState({ opponentHudDensity: "comfortable" });
  });

  afterEach(() => {
    cleanup();
  });

  for (const surface of SURFACES.filter((s) => s.name === "opponent tab" || s.name === "split-view header")) {
    it(`${surface.name}: no seat colour overrides the turn border on a shared team turn`, () => {
      useGameStore.setState({ gameState: teamTurn(2, [2, 3]) });
      surface.mount();

      for (const seat of [2, 3]) {
        const marked = surface.find(seat) as HTMLElement;
        expect(marked.classList.contains(surface.rose)).toBe(true);
        // An inline border colour would beat the class above.
        expect(marked.style.borderColor).toBe("");
      }
    });
  }

  for (const surface of SURFACES) {
    it(`${surface.name}: a teammate's seat carries the emerald turn mark on the viewer's team turn`, () => {
      useGameStore.setState({ gameState: teamTurn(1, [0, 1]) });
      surface.mount();

      expect(draws(surface.find(1), surface.emerald)).toBe(true);
      expect(draws(surface.find(1), surface.rose)).toBe(false);
      for (const seat of [2, 3]) {
        expect(draws(surface.find(seat), surface.emerald)).toBe(false);
        expect(draws(surface.find(seat), surface.rose)).toBe(false);
      }
    });

    it(`${surface.name}: both opposing seats carry the rose turn mark on their team turn`, () => {
      useGameStore.setState({ gameState: teamTurn(2, [2, 3]) });
      surface.mount();

      for (const seat of [2, 3]) {
        expect(draws(surface.find(seat), surface.rose)).toBe(true);
        expect(draws(surface.find(seat), surface.emerald)).toBe(false);
      }
      expect(draws(surface.find(1), surface.emerald)).toBe(false);
      expect(draws(surface.find(1), surface.rose)).toBe(false);
    });
  }
});
