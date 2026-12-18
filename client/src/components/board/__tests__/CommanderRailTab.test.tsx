import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { CommanderRailTab } from "../CommanderRailTab.tsx";

describe("CommanderRailTab", () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("renders no outline when the rail has no commander home or button panel to join", () => {
    // Run the scheduled measurement during layout: with no dock, panel or layout
    // under happy-dom the zero rects path must render nothing.
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      callback(0);
      return 1;
    });
    render(
      <div data-flex-zone="actionRail">
        <CommanderRailTab />
      </div>,
    );
    expect(document.querySelector(".commander-rail-tab")).toBeNull();
    expect(document.querySelector(".commander-rail-tab-seam")).toBeNull();
  });
});
