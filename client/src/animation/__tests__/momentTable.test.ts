import { expect, it } from "vitest";

import type { GameEvent } from "../../adapter/types.ts";
import { gameStateFactory } from "../../test/factories/gameStateFactory.ts";
import { readMoments } from "../momentTable.ts";

const board = gameStateFactory.withPlayers(0, 1).onTurn(5);

it("follows the last holder for each designation in a combined update", () => {
  const before = board.build({ monarch: 0 });
  const events: GameEvent[] = [
    { type: "MonarchChanged", data: { player_id: 1 } },
    { type: "InitiativeTaken", data: { player_id: 1 } },
    { type: "MonarchChanged", data: { player_id: 0 } },
  ];
  expect(readMoments(before, events, board.build({ monarch: 0, initiative: 1 }))).toBe(true);
  expect(readMoments(before, events, board.build({ monarch: 1, initiative: 1 }))).toBe(false);
  expect(readMoments(before, events, board.build({ monarch: 0, initiative: 0 }))).toBe(false);
});

it("distinguishes silent replacements from ordinary updates without holder events", () => {
  const before = board.build({ monarch: 1, next_timestamp: 40 });
  expect(readMoments(before, [], { ...before, next_timestamp: 41 })).toBe(true);
  expect(readMoments(before, [], { ...before, next_timestamp: 39 })).toBe(false);
  expect(readMoments(before, [], { ...before, turn_number: 4 })).toBe(false);
  expect(readMoments(before, [], { ...before, initiative: 0 })).toBe(false);
});
