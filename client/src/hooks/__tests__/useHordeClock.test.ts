import { describe, expect, it } from "vitest";

import {
  buildObjectMap,
  gameObjectFactory,
} from "../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers } from "../../test/factories/gameStateFactory.ts";
import {
  hordeCreatureCount,
  hordeLibraryCount,
  seatClockText,
  seatHasNoLifeTotal,
} from "../useHordeClock.ts";

function hordeState() {
  return buildGameState({
    players: buildPlayers([
      { id: 0, life: 24 },
      {
        id: 1,
        life: 100,
        has_no_life_total: true,
        library: [11, 12, 13],
      },
    ]),
  });
}

describe("useHordeClock helpers", () => {
  it("reads the engine's no-life-total flag per seat", () => {
    const state = hordeState();
    expect(seatHasNoLifeTotal(state, 1)).toBe(true);
    expect(seatHasNoLifeTotal(state, 0)).toBe(false);
    expect(seatHasNoLifeTotal(null, 1)).toBe(false);
  });

  it("reads the Horde library depth", () => {
    const state = hordeState();
    expect(hordeLibraryCount(state, 1)).toBe(3);
    expect(hordeLibraryCount(null, 1)).toBe(0);
  });

  it("reads the engine's per-seat creature census", () => {
    const state = buildGameState({
      ...hordeState(),
      derived: { horde: { creature_counts: { 1: 2 } } },
    });
    expect(hordeCreatureCount(state, 1)).toBe(2);
  });

  it("reads a missing census key as zero", () => {
    const state = buildGameState({
      ...hordeState(),
      derived: { horde: { creature_counts: { 1: 2 } } },
    });
    expect(hordeCreatureCount(state, 0)).toBe(0);
    expect(hordeCreatureCount(hordeState(), 1)).toBe(0);
    expect(hordeCreatureCount(null, 1)).toBe(0);
  });

  it("prefers the derived census over battlefield contents", () => {
    // Conflict direction: real creatures on the battlefield but no derived
    // census (an older server/peer) read as 0 — the engine's answer is the
    // only authority, never a client-side recount.
    const ooze = gameObjectFactory.creature().onBattlefield().controlledBy(1).withId(101).build();
    const elf = gameObjectFactory.creature().onBattlefield().controlledBy(1).withId(102).build();
    const state = buildGameState({
      ...hordeState(),
      objects: buildObjectMap(ooze, elf),
      battlefield: [101, 102],
    });
    expect(hordeCreatureCount(state, 1)).toBe(0);
  });

  it("renders the game-over summary from the library for Horde seats, life otherwise", () => {
    const state = hordeState();
    const formatLibrary = (count: number) => `Library (${count} cards)`;
    expect(seatClockText(state, 1, formatLibrary)).toBe("Library (3 cards)");
    expect(seatClockText(state, 0, formatLibrary)).toBe("24");
  });

  it("keeps the unbounded life readout for normal seats", () => {
    const state = buildGameState({
      ...hordeState(),
      derived: { life_magnitude: { 0: "Unbounded" } },
    });
    expect(seatClockText(state, 0, (count) => `Library (${count} cards)`)).toBe("∞");
  });
});
