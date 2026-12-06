import { describe, expect, it } from "vitest";

import { nudgeWouldCoverOpponentRows, type Box } from "../useNudgeYieldsToOpponentRows.ts";

// The 844 x 330 board measured in gameChromeScale's 4K Wild Growth case: the
// opponent's rows end at y 79, the rail (nudge, status row, priority control,
// action buttons) spans x 454..838 and, with the nudge drawn, starts at y 78.
const rows: Box[] = [{ left: 20, right: 830, top: 30, bottom: 79 }];
const railWithNudge: Box = { left: 454, right: 838, top: 78, bottom: 326 };
const NUDGE = 86;

describe("nudgeWouldCoverOpponentRows", () => {
  it("yields while the nudge puts the rail over an opponent's rows", () => {
    expect(nudgeWouldCoverOpponentRows(railWithNudge, true, NUDGE, rows)).toBe(true);
  });

  it("stays yielded once hidden, so the nudge does not flicker back", () => {
    const railWithout = { ...railWithNudge, top: railWithNudge.top + NUDGE };
    expect(nudgeWouldCoverOpponentRows(railWithout, false, NUDGE, rows)).toBe(true);
  });

  it("keeps the nudge wherever the rail has room above it", () => {
    const tall: Box = { ...railWithNudge, top: 400, bottom: 700 };
    expect(nudgeWouldCoverOpponentRows(tall, true, NUDGE, rows)).toBe(false);
    // Rows beside the rail, not above it, are not covered either.
    expect(nudgeWouldCoverOpponentRows(railWithNudge, true, NUDGE, [{ left: 0, right: 400, top: 30, bottom: 200 }])).toBe(false);
  });

  it("does not yield before the nudge has ever been measured", () => {
    expect(nudgeWouldCoverOpponentRows(railWithNudge, false, 0, rows)).toBe(false);
  });
});
