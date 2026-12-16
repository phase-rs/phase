import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import {
  buildGameState,
  buildPlayers,
  buildPriorityWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { ActionRailStatusRow } from "../ActionRailStatusRow.tsx";

const initialViewport = { width: window.innerWidth, height: window.innerHeight };

function setViewport(width: number, height: number) {
  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
  Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: height });
}

describe("ActionRailStatusRow", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    const waitingForGiada = buildPriorityWaitingFor({ data: { player: 1 } });
    useGameStore.setState({
      gameMode: "online",
      gameState: buildGameState({
        players: buildPlayers([{ id: 0, hand: [11, 12, 13, 14, 15] }, 1]),
        priority_player: 1,
        waiting_for: waitingForGiada,
      }),
      waitingFor: waitingForGiada,
    });
    useMultiplayerStore.setState({
      activePlayerId: 0,
      isSpectator: false,
      playerNames: new Map([[1, "Giada"]]),
    });
    setViewport(844, 390);
  });

  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
    setViewport(initialViewport.width, initialViewport.height);
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false, playerNames: new Map() });
  });

  it.each([
    { right: 500, wrapIntoUndo: false },
    { right: 350, wrapIntoUndo: false },
    { right: 500, wrapIntoUndo: true },
  ])("clears Undo with the rail ending at $right and wrapIntoUndo=$wrapIntoUndo", ({ right, wrapIntoUndo }) => {
    const hud = document.createElement("div");
    hud.dataset.flexZone = "playerHud";
    const plate = document.createElement("div");
    const undo = document.createElement("div");
    undo.dataset.playerHudSideControls = "";
    undo.dataset.placement = "side";
    plate.append(undo);
    hud.append(plate);
    plate.getBoundingClientRect = () => new DOMRect(200, 100, 120, 40);
    undo.getBoundingClientRect = () => new DOMRect(324, wrapIntoUndo ? 60 : 100, 40, 40);
    const view = render(<div data-flex-zone="actionRail"><ActionRailStatusRow /></div>);
    const row = screen.getByTestId("action-rail-status-row");
    const rail = row.closest<HTMLElement>("[data-flex-zone='actionRail']")!;
    Object.defineProperty(rail, "offsetWidth", { value: 200 });
    rail.getBoundingClientRect = () => new DOMRect(300, 100, 200, 100);
    row.getBoundingClientRect = () => wrapIntoUndo && row.style.maxWidth
      ? new DOMRect(326, 76, 174, 48)
      : new DOMRect(right - 200, 100, 200, 24);
    view.rerender(<div data-flex-zone="actionRail"><ActionRailStatusRow playerHud={plate} /></div>);
    if (wrapIntoUndo) {
      expect(row.style.maxWidth).toBe("");
      expect(row.style.bottom).toBe("70px");
    } else if (right === 500) expect(row.style.maxWidth).toBe("min(100%, 130px)");
    else expect(row.style.bottom).toBe("30px");
  });

  it("lifts when just one late chip outgrows the space beside Undo", async () => {
    const observers = new Map<Element, ResizeObserverCallback>();
    vi.stubGlobal("ResizeObserver", class {
      callback: ResizeObserverCallback;
      constructor(callback: ResizeObserverCallback) { this.callback = callback; }
      observe(element: Element) { observers.set(element, this.callback); }
      unobserve(element: Element) { observers.delete(element); }
      disconnect() { observers.clear(); }
    });
    const hud = document.createElement("div");
    hud.dataset.flexZone = "playerHud";
    const plate = hud.appendChild(document.createElement("div"));
    const undo = plate.appendChild(document.createElement("button"));
    undo.dataset.playerHudSideControls = "";
    undo.dataset.placement = "side";
    plate.getBoundingClientRect = () => new DOMRect(200, 100, 120, 40);
    undo.getBoundingClientRect = () => new DOMRect(324, 100, 40, 40);
    const view = render(<div data-flex-zone="actionRail"><ActionRailStatusRow /></div>);
    const row = screen.getByTestId("action-rail-status-row");
    const rail = row.parentElement!;
    Object.defineProperty(rail, "offsetWidth", { value: 200 });
    rail.getBoundingClientRect = () => new DOMRect(300, 100, 200, 100);
    row.getBoundingClientRect = () => new DOMRect(300, 100, 200, 24);
    view.rerender(<div data-flex-zone="actionRail"><ActionRailStatusRow playerHud={plate} /></div>);
    expect(row.style.maxWidth).toBe("min(100%, 130px)");
    const chip = row.appendChild(document.createElement("button"));
    await Promise.resolve();
    chip.getBoundingClientRect = () => new DOMRect(350, 100, 150, 24);
    observers.get(chip)?.([], {} as ResizeObserver);
    expect(row.style.bottom).toBe("30px");
  });

  it("shows compact chips on a short landscape screen and wraps them upward", () => {
    render(<ActionRailStatusRow />);
    expect(screen.getByTestId("action-rail-status-row")).toHaveClass("flex-wrap-reverse", "justify-end");
    const phaseChip = screen.getByRole("button", { name: /Current phase: Main 1\./ });
    expect(phaseChip).toHaveTextContent("Main 1");
    expect(phaseChip).not.toHaveTextContent("Main Phase 1");
    expect(screen.getByRole("button", { name: "View full hand (5 cards)" })).toHaveTextContent(/^5$/);
    expect(screen.getByRole("status")).toHaveTextContent("Waiting for Giada");
    expect(screen.getByRole("button", { name: /^Priority control:/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Manual" })).toBeInTheDocument();
    expect(phaseChip.parentElement).toContainElement(screen.getByTestId("bar-mode-chip"));
  });

  it("lets taps through the gap between the phase chip and the mode chip on a tall landscape tablet", () => {
    // 1000x750: below the desktop breakpoint, not a short screen. The chips sit in a wrapper whose 6px gap can lie over a hand card.
    setViewport(1000, 750);
    render(<ActionRailStatusRow />);
    const wrapper = screen.getByRole("button", { name: /Current phase: Main 1\./ }).parentElement!;
    expect(wrapper).toContainElement(screen.getByTestId("bar-mode-chip"));
    expect(wrapper, "an empty box over the hand takes no tap").toHaveAttribute("data-tap-through");
  });

  it("keeps the full row on desktop, even in a short window", () => {
    // Short enough for useIsCompactHeight, but `lg` wide: still desktop.
    setViewport(1280, 450);
    render(<ActionRailStatusRow />);
    expect(screen.getByTestId("action-rail-status-row")).toHaveClass("max-w-full", "flex-wrap");
    expect(screen.getByRole("button", { name: /Current phase/ })).toHaveTextContent("Main Phase 1");
    expect(screen.getByRole("button", { name: "View full hand (5 cards)" })).toHaveTextContent("Hand 5");
  });
});
