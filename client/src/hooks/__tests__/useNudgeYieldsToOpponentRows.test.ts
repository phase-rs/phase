import { describe, expect, it } from "vitest";

import { nudgeFootprint, nudgeWouldCoverOpponentRows, type Box } from "../useNudgeYieldsToOpponentRows.ts";

// The 844 x 330 board measured in gameChromeScale's 4K Wild Growth case: the
// opponent's rows end at y 79, the rail (hint, status row, priority control,
// action buttons) spans x 454..838 and, with the hint drawn, starts at y 78.
const rows: Box[] = [{ left: 20, right: 830, top: 30, bottom: 79 }];
const railWithNudge: Box = { left: 454, right: 838, top: 78, bottom: 326 };
const NUDGE = { height: 86, width: 384 };

describe("nudgeWouldCoverOpponentRows", () => {
  it("yields while the hint puts the rail over an opponent's rows", () => {
    expect(nudgeWouldCoverOpponentRows(railWithNudge, true, NUDGE, rows)).toBe(true);
  });

  it("stays yielded once hidden, so the hint does not flicker back", () => {
    const railWithout = { ...railWithNudge, top: railWithNudge.top + NUDGE.height };
    expect(nudgeWouldCoverOpponentRows(railWithout, false, NUDGE, rows)).toBe(true);
  });

  it("keeps the hint wherever the rail has room above it", () => {
    const tall: Box = { ...railWithNudge, top: 400, bottom: 700 };
    expect(nudgeWouldCoverOpponentRows(tall, true, NUDGE, rows)).toBe(false);
    // Rows beside the rail, not above it, are not covered either.
    expect(nudgeWouldCoverOpponentRows(railWithNudge, true, NUDGE, [{ left: 0, right: 400, top: 30, bottom: 200 }])).toBe(false);
  });

  it("does not yield before the hint has ever been measured", () => {
    expect(nudgeWouldCoverOpponentRows(railWithNudge, false, null, rows)).toBe(false);
  });

  it("gives the same answer shown and hidden at a 2x rail scale, a 1 px overlap and room", () => {
    // A 86 px hint and a 6 px layout gap on a rail scaled 2x: 172 + 12 viewport px.
    const shownHint: Box = { left: 500, right: 838, top: 200, bottom: 372 };
    const shownRail: Box = { left: 454, right: 838, top: 200, bottom: 700 };
    const footprint = nudgeFootprint(shownHint, shownRail, 6, 2);
    expect(footprint).toEqual({ height: 184, width: 338 });
    const hiddenRail: Box = { ...shownRail, top: shownRail.top + footprint.height };
    for (const [overlap, covers] of [[1, true], [0, false], [-4, false]] as const) {
      const row: Box[] = [{ left: 0, right: 900, top: 0, bottom: shownRail.top + overlap }];
      expect(nudgeWouldCoverOpponentRows(shownRail, true, footprint, row)).toBe(covers);
      expect(nudgeWouldCoverOpponentRows(hiddenRail, false, footprint, row)).toBe(covers);
    }
    // The layout-pixel gap (the old reading) predicts room while hidden at a
    // 1 px overlap, so the hint would come back and yield again.
    const layoutGap = { ...footprint, height: 172 + 6 };
    const oneRow: Box[] = [{ left: 0, right: 900, top: 0, bottom: shownRail.top + 1 }];
    expect(nudgeWouldCoverOpponentRows(hiddenRail, false, layoutGap, oneRow)).toBe(false);
  });

  it("counts only the hint's own band, not rows beside the rail's other controls", () => {
    // A 200 px wide hint against the right edge (x 638..838); the row reaches x 600.
    const narrow = { height: 86, width: 200 };
    const row: Box[] = [{ left: 0, right: 600, top: 0, bottom: 300 }];
    expect(nudgeWouldCoverOpponentRows(railWithNudge, true, narrow, row)).toBe(false);
    expect(nudgeWouldCoverOpponentRows({ ...railWithNudge, top: 164 }, false, narrow, row)).toBe(false);
  });

  it("keeps a hint wider than the rest of the rail yielded while hidden", () => {
    // Hidden, the rail narrows to its controls (x 700..838); the hint reached x 454.
    const hiddenRail: Box = { left: 700, right: 838, top: 164, bottom: 326 };
    const leftRow: Box[] = [{ left: 0, right: 600, top: 0, bottom: 120 }];
    expect(nudgeWouldCoverOpponentRows(hiddenRail, false, NUDGE, leftRow)).toBe(true);
  });
});
