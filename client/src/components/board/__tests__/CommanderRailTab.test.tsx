import { act, cleanup, render } from "@testing-library/react";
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

  // A board with one card level with the commander, its right edge `cardRight` px across.
  function mountBoard(cardRight: number, railScale = 1) {
    const boxes = new Map<string, { left: number; top: number; right: number; bottom: number }>([
      ["rail", { left: 0, top: 0, right: 400, bottom: 400 }],
      ["dock", { left: 300, top: 100, right: 380, bottom: 210 }],
      ["panel", { left: 290, top: 260, right: 400, bottom: 400 }],
      ["card", { left: cardRight - 80, top: 120, right: cardRight, bottom: 200 }],
    ]);
    // A rail scaled in the layout editor: its box shrinks while its own width does not.
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
      return this.dataset.box === "rail" ? 400 / railScale : 0;
    });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const box = boxes.get(this.dataset.box ?? "") ?? { left: 0, top: 0, right: 0, bottom: 0 };
      return { ...box, x: box.left, y: box.top, width: box.right - box.left, height: box.bottom - box.top, toJSON: () => box } as DOMRect;
    });
    // The frame runs at once and reports no frame pending, so every later request measures again.
    const frame = vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      callback(0);
      return 0;
    });
    const tree = (withTab: boolean) => (
      <div data-game-board-column="">
        <div data-flex-zone="battlefield" data-box="zone">
          <div data-rail-yield="">
            <div data-permanent-card="1" data-box="card" />
          </div>
        </div>
        <div data-flex-zone="actionRail" data-box="rail">
          {withTab && <CommanderRailTab />}
          <div data-commander-home="">
            <div data-command-dock="player" data-box="dock" />
          </div>
          <div className="corner-action-panel" data-box="panel" />
        </div>
      </div>
    );
    const view = render(tree(true));
    const outlineLeft = () => Number.parseFloat(document.querySelector<HTMLElement>(".commander-rail-tab")?.style.left ?? "NaN");
    return { boxes, frame, view, outlineLeft, withoutTab: () => view.rerender(tree(false)) };
  }

  it("narrows its padding where a board card comes closer than the 16px gap", () => {
    // 21px to the card: 5px of padding keeps the 16px gap; with room, the full 8px.
    expect(mountBoard(279).outlineLeft()).toBe(295);
    cleanup();
    vi.restoreAllMocks();
    expect(mountBoard(200).outlineLeft()).toBe(292);
  });

  it("keeps the full 16 screen pixels to a card when the rail is scaled down", () => {
    // The rail at 0.75x: 20px to the card leaves 4 screen pixels of padding, which is 16/3 rail
    // units. Taking the 16 off after dividing by the scale would leave 12 pixels.
    const { outlineLeft } = mountBoard(280, 0.75);
    expect(outlineLeft()).toBeCloseTo(300 / 0.75 - 16 / 3, 5);
    // On screen the outline stands 16px from the card.
    expect(outlineLeft() * 0.75 - 280).toBeCloseTo(16, 5);
  });

  it("measures again when a card only moves (the layout editor restyles its column)", async () => {
    const { boxes, outlineLeft } = mountBoard(279);
    // Let the measurements asked for by mounting finish first, so only the move can change what is measured.
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
    expect(outlineLeft()).toBe(295);
    // The column moves its card 5px closer; nothing changes size.
    boxes.set("card", { left: 204, top: 120, right: 284, bottom: 200 });
    await act(async () => {
      document.querySelector<HTMLElement>("[data-flex-zone='battlefield']")!.style.translate = "5px 0";
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(outlineLeft()).toBe(300);
  });

  it("stops listening once it leaves", async () => {
    const { frame, withoutTab } = mountBoard(279);
    // The board stays; only the outline leaves.
    withoutTab();
    expect(document.querySelector("[data-flex-zone='battlefield']")).not.toBeNull();
    frame.mockClear();
    await act(async () => {
      document.querySelector<HTMLElement>("[data-flex-zone='battlefield']")?.style.setProperty("translate", "5px 0");
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(frame).not.toHaveBeenCalled();
  });
});
