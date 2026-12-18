import { act } from "react";
import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { StackTargetArcs } from "../StackTargetArcs.tsx";
import type { GameObject } from "../../../adapter/types.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameObject } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";

const SOURCE = 10;
const TARGET = 7;

function object(zone: "Battlefield" | "Graveyard" | "Exile" = "Battlefield", incarnation = 0) {
  return buildGameObject({
    id: TARGET, name: "Llanowar Elves", zone, incarnation, display_visible_to_viewer: true,
  });
}

function stateWith(object: GameObject) {
  return buildGameState({ objects: { [TARGET]: object } });
}

function setLive(object: GameObject) {
  act(() => useGameStore.setState({ gameState: stateWith(object) }));
}

function seedDom() {
  const source = document.createElement("div");
  source.setAttribute("data-stack-entry", String(SOURCE));
  source.getBoundingClientRect = () => new DOMRect(100, 500, 80, 120);
  const target = document.createElement("div");
  target.setAttribute("data-object-id", String(TARGET));
  target.getBoundingClientRect = () => new DOMRect(400, 100, 80, 120);
  document.body.append(source, target);
  return { target };
}

const entry = buildStackEntry({ id: SOURCE, source_id: SOURCE, controller: 0 });
const details = {
  [String(SOURCE)]: {
    source_name: "Lightning Bolt",
    kind_label: "Spell",
    controller: 0,
    targets: [{ target: { Object: TARGET }, label: "Target" }],
  },
};

function renderArcs() {
  return render(
    <StackTargetArcs
      stack={[entry]}
      activeEntryId={SOURCE}
      isCollapsed={false}
      detailsByEntry={details}
      stackEntryRepresentatives={new Map([[SOURCE, SOURCE]])}
    />,
  );
}

function frame() {
  act(() => {
    vi.advanceTimersByTime(16);
  });
}

const arrows = () => document.querySelectorAll('svg path[fill="none"]').length;

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) =>
    setTimeout(() => callback(16), 16) as unknown as number);
  vi.stubGlobal("cancelAnimationFrame", (handle: number) => clearTimeout(handle));
  useGameStore.getState().reset();
  useAnimationStore.getState().clearQueue();
  useAnimationStore.setState({ presentationSnapshotSeq: 0, abandonedSnapshotSeq: 0 });
  usePreferencesStore.setState({ vfxQuality: "full" });
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("StackTargetArcs target lifetime", () => {
  it("hides an arrow once its veiled target has left", () => {
    setLive(object());
    seedDom();
    renderArcs();
    frame();
    expect(arrows()).toBe(1);

    act(() => {
      useAnimationStore.getState().veilFlight(TARGET);
      useAnimationStore.getState().setAnimationNewState(stateWith(object("Exile")));
    });
    expect(arrows()).toBe(0);
  });

  it("keeps an arrow whose target is merely veiled", () => {
    setLive(object());
    seedDom();
    renderArcs();
    frame();
    expect(arrows()).toBe(1);

    act(() => {
      useAnimationStore.getState().veilFlight(TARGET);
      useAnimationStore.getState().setAnimationNewState(stateWith(object()));
    });
    expect(arrows()).toBe(1);
  });

  it("hides an arrow when its target returns as a new incarnation", () => {
    setLive(object());
    seedDom();
    renderArcs();
    frame();
    expect(arrows()).toBe(1);

    setLive(object("Battlefield", 1));
    expect(arrows()).toBe(0);
  });

  it("lets a settled arrow rest while unrelated updates commit", () => {
    setLive(object());
    const { target } = seedDom();
    renderArcs();
    for (let i = 0; i < 20; i++) frame();
    const measure = vi.spyOn(target, "getBoundingClientRect");

    setLive(object());
    act(() => useAnimationStore.getState().veilFlight(999));
    for (let i = 0; i < 5; i++) frame();

    expect(measure).not.toHaveBeenCalled();
    expect(arrows()).toBe(1);
  });

  it("keeps an arrow targeting a card that was in the graveyard from the start", () => {
    setLive(object("Graveyard"));
    seedDom();
    renderArcs();
    frame();
    expect(arrows()).toBe(1);
  });
});
