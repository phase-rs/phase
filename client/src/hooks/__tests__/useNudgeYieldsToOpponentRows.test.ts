import { describe, expect, it } from "vitest";

import { HIDDEN_ROUNDING_PX, isClearColor, nudgeFootprint, nudgeWouldCoverOpponentRows, type Box, type RailScale } from "../useNudgeYieldsToOpponentRows.ts";

describe("isClearColor", () => {
  // The strings a browser computes for `background-color`.
  it.each(["rgb(255, 0, 0)", "rgb(0, 0, 0)", "rgb(0 0 0)", "rgba(0, 0, 0, 0.5)", "rgb(0 0 0 / 0.5)", "color(srgb 1 0 0)", "red"])(
    "%s draws", (color) => {
      expect(isClearColor(color)).toBe(false);
    },
  );
  it.each(["transparent", "rgba(0, 0, 0, 0)", "rgb(0 0 0 / 0)", "color(srgb 1 0 0 / 0)", "rgba(0,0,0,0%)", "hsl(0 100% 50% / 0%)"])(
    "%s draws nothing", (color) => {
      expect(isClearColor(color)).toBe(true);
    },
  );
});

// The 844 x 330 board measured in gameChromeScale's 4K Wild Growth case: the
// opponent's rows end at y 79, the rail (hint, status row, priority control,
// action buttons) spans x 454..838 and, with the hint drawn, starts at y 78.
const rows: Box[] = [{ left: 20, right: 830, top: 30, bottom: 79 }];
const railWithNudge: Box = { left: 454, right: 838, top: 78, bottom: 326 };
const NUDGE = { height: 86, width: 384 };
const AT = (factor: number): RailScale => ({ x: factor, y: factor });

describe("nudgeWouldCoverOpponentRows", () => {
  it("yields while the hint puts the rail over an opponent's rows", () => {
    expect(nudgeWouldCoverOpponentRows(railWithNudge, true, NUDGE, AT(1), rows)).toBe(true);
  });

  it("stays yielded once hidden, so the hint does not flicker back", () => {
    const railWithout = { ...railWithNudge, top: railWithNudge.top + NUDGE.height };
    expect(nudgeWouldCoverOpponentRows(railWithout, false, NUDGE, AT(1), rows)).toBe(true);
  });

  it("keeps the hint wherever the rail has room above it", () => {
    const tall: Box = { ...railWithNudge, top: 400, bottom: 700 };
    expect(nudgeWouldCoverOpponentRows(tall, true, NUDGE, AT(1), rows)).toBe(false);
    // Rows beside the rail, not above it, are not covered either.
    expect(nudgeWouldCoverOpponentRows(railWithNudge, true, NUDGE, AT(1), [{ left: 0, right: 400, top: 30, bottom: 200 }])).toBe(false);
  });

  it("does not yield before the hint has ever been measured", () => {
    expect(nudgeWouldCoverOpponentRows(railWithNudge, false, null, AT(1), rows)).toBe(false);
  });

  it("gives the same answer shown and hidden at a 2x rail scale, a 1 px overlap and room, and holds a yield inside the rounding sliver", () => {
    // A 86 px hint and a 6 px layout gap on a rail scaled 2x: 172 + 12 viewport px.
    const shownHint: Box = { left: 500, right: 838, top: 200, bottom: 372 };
    const shownRail: Box = { left: 454, right: 838, top: 200, bottom: 700 };
    const footprint = nudgeFootprint(shownHint, shownRail, 6, AT(2));
    expect(footprint).toEqual({ height: 92, width: 169 });
    const hiddenRail: Box = { ...shownRail, top: shownRail.top + 184 };
    expect(HIDDEN_ROUNDING_PX).toBe(1);
    // A row edge at the band's top or less than 1 px above it reads as clear
    // drawn but covered hidden: a yielded hint stays yielded there, since the
    // rail laid out without it can sit a fraction of a pixel off the prediction.
    for (const [overlap, shown, hidden] of [[1, true, true], [0, false, true], [-0.5, false, true], [-1, false, false], [-4, false, false]] as const) {
      const row: Box[] = [{ left: 0, right: 900, top: 0, bottom: shownRail.top + overlap }];
      expect(nudgeWouldCoverOpponentRows(shownRail, true, footprint, AT(2), row)).toBe(shown);
      expect(nudgeWouldCoverOpponentRows(hiddenRail, false, footprint, AT(2), row)).toBe(hidden);
    }
    // Adding the layout-pixel gap to the viewport height (the old reading,
    // 172 + 6 = 178 viewport px) predicts room while hidden at a 1 px overlap,
    // so the hint would come back and yield again.
    const oldReading = { height: 178 / 2, width: 169 };
    const oneRow: Box[] = [{ left: 0, right: 900, top: 0, bottom: shownRail.top + 1 }];
    expect(nudgeWouldCoverOpponentRows(hiddenRail, false, oldReading, AT(2), oneRow)).toBe(false);
  });

  it("applies the live rail scale to a footprint measured at another scale while hidden", () => {
    // Measured at 1x (86 + 6 rail px), then the rail is rescaled while yielded.
    const footprint = nudgeFootprint({ left: 454, right: 838, top: 0, bottom: 86 }, railWithNudge, 6, AT(1));
    expect(footprint).toEqual({ height: 92, width: 384 });
    const hiddenRail: Box = { left: 700, right: 838, top: 400, bottom: 800 };
    const row: Box[] = [{ left: 0, right: 900, top: 0, bottom: 300 }];
    // The band is 184 px at 2x (top 216: covers), 92 at 1x (top 308: clear),
    // 46 at the 0.5x bound (top 354: clear).
    expect(nudgeWouldCoverOpponentRows(hiddenRail, false, footprint, AT(2), row)).toBe(true);
    expect(nudgeWouldCoverOpponentRows(hiddenRail, false, footprint, AT(1), row)).toBe(false);
    expect(nudgeWouldCoverOpponentRows(hiddenRail, false, footprint, AT(0.5), row)).toBe(false);
    // Scaled back up to 2x it yields again, from the same remembered footprint.
    expect(nudgeWouldCoverOpponentRows(hiddenRail, false, footprint, AT(2), row)).toBe(true);
  });

  it("counts only the hint's own band, not rows beside the rail's other controls", () => {
    // A 200 px wide hint against the right edge (x 638..838); the row reaches x 600.
    const narrow = { height: 86, width: 200 };
    const row: Box[] = [{ left: 0, right: 600, top: 0, bottom: 300 }];
    expect(nudgeWouldCoverOpponentRows(railWithNudge, true, narrow, AT(1), row)).toBe(false);
    expect(nudgeWouldCoverOpponentRows({ ...railWithNudge, top: 164 }, false, narrow, AT(1), row)).toBe(false);
  });

  it("keeps a hint wider than the rest of the rail yielded while hidden", () => {
    // Hidden, the rail narrows to its controls (x 700..838); the hint reached x 454.
    const hiddenRail: Box = { left: 700, right: 838, top: 164, bottom: 326 };
    const leftRow: Box[] = [{ left: 0, right: 600, top: 0, bottom: 120 }];
    expect(nudgeWouldCoverOpponentRows(hiddenRail, false, NUDGE, AT(1), leftRow)).toBe(true);
  });
});
