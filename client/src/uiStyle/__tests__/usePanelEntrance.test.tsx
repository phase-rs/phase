import { renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { useActiveUiStyle } from "../applyUiStyle";
import { UI_STYLES } from "../uiStyle";
import { usePanelEntrance } from "../usePanelEntrance";

const entrance = (duration: number) => renderHook(() => usePanelEntrance(duration)).result.current;

afterEach(() => useActiveUiStyle.setState({ style: "classic", moves: false }));

describe("usePanelEntrance", () => {
  it("adds nothing to a panel in the default look", () => {
    expect(entrance(0.2)).toEqual({});
  });

  it.each(UI_STYLES.filter((style) => style !== "classic"))("opens a %s panel at the pace of its own entrance", (style) => {
    useActiveUiStyle.setState({ style, moves: true });
    const normal = entrance(0.2);
    expect(normal.initial).toHaveProperty("clipPath");
    // The clip must not outlive the entrance: it would cut what hangs outside the panel.
    expect(normal.animate?.transitionEnd).toEqual({ clipPath: "none", filter: "none" });
    const length = (duration: number) => (entrance(duration).transition as { clipPath: { duration: number } }).clipPath.duration;
    expect(length(0.4)).toBeCloseTo(length(0.2) * 2);
  });

  it("adds nothing when the panel opens at once or the style may not move", () => {
    useActiveUiStyle.setState({ style: "empress", moves: true });
    expect(entrance(0)).toEqual({});
    useActiveUiStyle.setState({ moves: false });
    expect(entrance(0.2)).toEqual({});
  });
});
