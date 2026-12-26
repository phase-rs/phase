import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { AttackRequirementBadges } from "../AttackRequirementBadges.tsx";
import { BlockerConstraintBadges } from "../BlockerConstraintBadges.tsx";
import { BlockRequirementBadges } from "../BlockRequirementBadges.tsx";
import { GameplayTooltip } from "../../ui/GameplayTooltip.tsx";

// Isolate geometry from the engine's already-tested constraint projection.
vi.mock("../useAttackRequirements.ts", () => ({ useAttackRequirements: () => ({
  byObject: new Map([[1, { objectId: 1, kind: "MustAttack", status: "pending", sources: [] }]]),
}) }));
vi.mock("../useBlockerConstraints.ts", () => ({ useBlockerConstraints: () => ({
  byObject: new Map([[1, { objectId: 1, kind: "CantBlock", status: "info", sources: [], attackers: [] }]]),
}) }));
vi.mock("../useBlockRequirements.ts", () => ({ useBlockRequirements: () => ({
  byAttacker: new Map([[1, { attackerId: 1, required: 2, sources: [] }]]),
}) }));

let frames: Map<number, FrameRequestCallback>;
let nextId: number;
const game = useGameStore.getState();
function flush(count = 20) {
  for (let index = 0; index < count; index++) {
    const pending = [...frames.values()];
    frames.clear();
    for (const callback of pending) callback(performance.now());
  }
}
beforeEach(() => {
  frames = new Map();
  nextId = 1;
  vi.spyOn(window, "requestAnimationFrame").mockImplementation(callback => {
    const id = nextId++;
    frames.set(id, callback);
    return id;
  });
  vi.spyOn(window, "cancelAnimationFrame").mockImplementation(id => { frames.delete(id); });
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  useGameStore.setState({ gameState: null });
});
afterEach(() => {
  cleanup();
  document.querySelectorAll("[data-test-anchor]").forEach(element => element.remove());
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  useGameStore.setState(game, true);
});

describe("settled overlay anchors", () => {
  it.each([AttackRequirementBadges, BlockerConstraintBadges, BlockRequirementBadges])("wakes %s after a settled card later moves and tilts", Component => {
    const card = document.createElement("div");
    card.dataset.objectId = "1";
    card.dataset.testAnchor = "";
    let rect = new DOMRect(100, 200, 80, 60);
    card.getBoundingClientRect = () => rect;
    document.body.append(card);
    render(<Component />);
    act(() => flush());
    const badge = document.querySelector<HTMLElement>("span[title]")!.parentElement!;
    expect(badge.style.left).toBe("140px");
    expect(badge.style.top).toBe("200px");
    expect(frames.size).toBe(0);

    rect = new DOMRect(240, 310, 100, 90);
    act(() => { card.dispatchEvent(new Event("transitionrun", { bubbles: true })); flush(1); });
    expect(badge.style.left).toBe("290px");
    expect(badge.style.top).toBe("310px");
    act(() => { card.dispatchEvent(new Event("transitionend", { bubbles: true })); flush(); });
    expect(frames.size).toBe(0);

    rect = new DOMRect(260, 330, 100, 90);
    act(() => { window.dispatchEvent(new Event("scroll")); flush(); });
    expect(badge.style.left).toBe("310px");
    expect(badge.style.top).toBe("330px");
    expect(frames.size).toBe(0);
  });

  it("moves an already-open gameplay tooltip with its settled trigger", () => {
    render(<button className="group">Resolve<GameplayTooltip>Pass priority.</GameplayTooltip></button>);
    const trigger = screen.getByRole("button", { name: "Resolve" });
    const tooltip = screen.getByRole("tooltip", { hidden: true });
    let rect = new DOMRect(100, 250, 80, 60);
    trigger.getBoundingClientRect = () => rect;
    Object.defineProperties(tooltip, { offsetWidth: { value: 100 }, offsetHeight: { value: 20 } });
    fireEvent.pointerMove(trigger, { pointerType: "mouse" });
    act(() => flush());
    expect(tooltip.style.left).toBe("80px");
    expect(tooltip.style.top).toBe("222px");
    expect(frames.size).toBe(0);

    rect = new DOMRect(250, 300, 90, 80);
    act(() => { trigger.dispatchEvent(new Event("transitionrun", { bubbles: true })); flush(1); });
    expect(tooltip.style.left).toBe("240px");
    expect(tooltip.style.top).toBe("272px");
    act(() => { trigger.dispatchEvent(new Event("transitionend", { bubbles: true })); flush(); });
    expect(frames.size).toBe(0);
  });
});
