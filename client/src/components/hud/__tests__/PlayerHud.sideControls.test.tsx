import { act } from "react";
import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { PlayerHud } from "../PlayerHud.tsx";

describe("PlayerHud side controls", () => {
  const original = Object.getOwnPropertyDescriptor(Element.prototype, "animate");
  const animate = vi.fn();
  let resized: (() => void)[] = [];

  beforeEach(() => {
    resized = [];
    animate.mockClear();
    Object.defineProperty(Element.prototype, "animate", { configurable: true, value: animate });
    vi.stubGlobal("ResizeObserver", class {
      constructor(callback: () => void) { resized.push(callback); }
      observe() {}
      unobserve() {}
      disconnect() {}
    });
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    useGameStore.setState({ gameState: buildGameState(), gameMode: "ai" });
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    useGameStore.getState().reset();
    if (original) Object.defineProperty(Element.prototype, "animate", original);
    else Reflect.deleteProperty(Element.prototype, "animate");
  });

  it("docks in the rail host from mount, lays the controls in a row, and ignores host and rail geometry", () => {
    const column = document.createElement("div");
    const host = document.createElement("div");
    column.append(host);
    document.body.append(column);
    let columnTop = 800;
    column.getBoundingClientRect = () => new DOMRect(0, columnTop, 200, 400);
    Object.defineProperty(column, "offsetHeight", { configurable: true, value: 400 });
    host.getBoundingClientRect = () => new DOMRect(0, columnTop, 200, 24);
    render(
      <div data-player-bar-slot="">
        <PlayerHud sideControlsHost={host} />
      </div>,
    );
    const controls = document.querySelector("[data-player-hud-side-controls]")!;
    expect(controls).toHaveAttribute("data-placement", "rail");
    expect(host).toContainElement(controls as HTMLElement);
    expect(controls.className).toContain("flex-row-reverse");
    expect(controls.className).toContain("items-center");
    expect(controls.className).not.toContain("flex-col-reverse");
    // A whole class token check: touch extensions' "after:absolute" is not the column's position.
    expect(controls.className.split(/\s+/)).not.toContain("absolute");
    expect(animate.mock.contexts.filter((element) => element === controls)).toHaveLength(0);
    // Docked in the status line, the extension stays inside the button: the slot measures the button and keeps row gaps.
    const dockedTokens = controls.className.split(/\s+/);
    expect(dockedTokens).not.toContain("touch-tablet:pr-2");
    expect(dockedTokens).toContain("touch-tablet:[&>button]:after:right-0");

    columnTop = 10;
    column.getBoundingClientRect = () => new DOMRect(0, columnTop, 200, 40);
    host.getBoundingClientRect = () => new DOMRect(0, columnTop, 200, 40);
    act(() => {
      resized.forEach((run) => run());
    });
    expect(controls).toHaveAttribute("data-placement", "rail");
    expect(host).toContainElement(controls as HTMLElement);
    expect(controls.className).not.toContain("bottom-full");
    expect(animate.mock.contexts.filter((element) => element === controls)).toHaveLength(0);
    column.remove();
  });

  it("goes back beside the plate when the host is removed, snapping as the resize does", () => {
    const host = document.createElement("div");
    document.body.append(host);
    const view = render(<PlayerHud sideControlsHost={host} />);
    const controls = document.querySelector("[data-player-hud-side-controls]")!;
    expect(controls).toHaveAttribute("data-placement", "rail");
    expect(host).toContainElement(controls as HTMLElement);

    view.rerender(<PlayerHud />);
    expect(controls).toHaveAttribute("data-placement", "side");
    expect(host).not.toContainElement(controls as HTMLElement);
    expect(controls.className).not.toContain("bottom-full");
    expect(animate.mock.contexts.filter((element) => element === controls)).toHaveLength(0);
    host.remove();
  });

  it("stays beside the plate when there is no rail host", () => {
    render(<PlayerHud />);
    const controls = document.querySelector("[data-player-hud-side-controls]")!;
    expect(controls).toHaveAttribute("data-placement", "side");
    expect(controls.className).not.toContain("bottom-full");
    // Beside the plate, the padding contains the extension so the slot reserves room for it.
    const sideTokens = controls.className.split(/\s+/);
    expect(sideTokens).toContain("touch-tablet:pr-2");
    expect(sideTokens).toContain("touch-tablet:[&>button]:after:-right-2");
  });
});
