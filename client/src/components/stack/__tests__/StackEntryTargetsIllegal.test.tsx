import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import { StackEntry } from "../StackEntry.tsx";
import { resetTargetsIllegalCues, showTargetsIllegalCue } from "../../../animation/targetsIllegalCues.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import type { GameState, GameObject, ObjectId, StackEntry as StackEntryType, StackEntryDisplay } from "../../../adapter/types.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";

const motionState = vi.hoisted(() => ({ reduced: false }));
vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  return { ...actual, useReducedMotion: () => motionState.reduced };
});
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));
vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: vi.fn() }));

const BOLT = 80;
const FLAMETONGUE = 81;
// A spell is its own stack entry: the engine gives both the same id.
const BOLT_OBJECT = BOLT;
const FLAMETONGUE_OBJECT = 8;
const BEARS_OBJECT = 9;

const lightningBolt = buildStackEntry({
  id: BOLT,
  source_id: BOLT_OBJECT,
  controller: 0,
  kind: { type: "Spell", data: { card_id: 70, ability: { targets: [{ Object: 150 }] } } },
});

const flametongueKavu = buildStackEntry({
  id: FLAMETONGUE,
  source_id: FLAMETONGUE_OBJECT,
  controller: 0,
  kind: {
    type: "TriggeredAbility",
    data: {
      source_id: FLAMETONGUE_OBJECT,
      source_name: "Flametongue Kavu",
      description: "When Flametongue Kavu enters, it deals 4 damage to target creature.",
      ability: { targets: [{ Object: 150 }] },
    },
  },
});

function gameStateWith(objects: GameObject[]): GameState {
  return buildGameState({
    objects: buildObjectMap(...objects),
    stack: [lightningBolt, flametongueKavu],
  });
}

const objects = [
  buildGameObject({ id: BOLT_OBJECT, card_id: 70, name: "Lightning Bolt", zone: "Stack" }),
  buildGameObject({ id: FLAMETONGUE_OBJECT, card_id: 71, name: "Flametongue Kavu", zone: "Battlefield" }),
  buildGameObject({ id: BEARS_OBJECT, card_id: 72, name: "Grizzly Bears", zone: "Battlefield" }),
];

const cardSize = { width: 112, height: 156 };

function entryNode(id: number) {
  return document.querySelector<HTMLElement>(`[data-stack-entry="${id}"]`)!;
}

function cardWrapper(id: number) {
  return entryNode(id).querySelector<HTMLElement>("div.overflow-hidden")!;
}

function renderEntry(
  entry: StackEntryType,
  extra: { groupCount?: number; groupedObjectIds?: ObjectId[]; failedMemberIds?: ObjectId[]; live?: boolean; details?: StackEntryDisplay } = {},
) {
  return render(
    <StackEntry
      entry={entry}
      index={0}
      isTop={!extra.live}
      cardSize={cardSize}
      groupCount={extra.groupCount}
      groupedObjectIds={extra.groupedObjectIds}
      failedMemberIds={extra.failedMemberIds}
      heldState={extra.live ? undefined : gameStateWith(objects)}
      details={extra.details}
    />,
  );
}

function expectNoSlotStyling(wrapper: HTMLElement) {
  expect(wrapper.style.filter).toBe("");
  expect(wrapper.style.transform).toBe("");
  expect(wrapper.style.transition).toBe("");
}

beforeEach(() => {
  motionState.reduced = false;
  useGameStore.getState().reset();
  useUiStore.setState({ inspectedObjectId: null });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  resetTargetsIllegalCues();
  useGameStore.setState({ gameState: gameStateWith(objects) });
});

afterEach(() => {
  cleanup();
  resetTargetsIllegalCues();
  useGameStore.getState().reset();
});

describe("StackEntry all-targets-illegal cue", () => {
  it("greys and dips a single card and shows the outlined mark", () => {
    renderEntry(lightningBolt);
    const wrapper = cardWrapper(BOLT);
    expectNoSlotStyling(wrapper);
    expect(screen.queryByText("All targets illegal")).toBeNull();

    let remove!: () => void;
    act(() => {
      remove = showTargetsIllegalCue({ key: "bolt-fizzle-1", objectId: BOLT, mode: "slot" });
    });

    expect(screen.getByText("All targets illegal")).toBeInTheDocument();
    expect(wrapper.style.filter).toBe("grayscale(1) brightness(0.72)");
    expect(wrapper.style.transform).toBe("translateY(6px)");
    expect(wrapper.style.transition).toBe("filter 120ms ease-out, transform 120ms ease-out");
    const mark = screen.getByText("All targets illegal").closest('[aria-hidden="true"]')!;
    expect(mark.className).toContain("rounded-[8px]");
    expect(mark.className).toContain("border-[rgba(255,255,255,0.55)]");

    // The badges are siblings of the dimmed image wrapper, not inside its filter.
    expect(screen.queryByTestId("stack-next-badge")).toBeNull();
    expect(wrapper.contains(screen.getByTestId("stack-controller-name-pill"))).toBe(false);

    act(() => remove());
    expect(screen.queryByText("All targets illegal")).toBeNull();
    expectNoSlotStyling(wrapper);
  });

  it("shows only the mark for a live group with a failed member", () => {
    renderEntry(lightningBolt, { live: true, groupCount: 2, groupedObjectIds: [BOLT, 82, 83], failedMemberIds: [82] });

    act(() => {
      showTargetsIllegalCue({ key: "group-fizzle-1", objectId: 82, mode: "slot" });
    });

    expect(screen.getByText("All targets illegal")).toBeInTheDocument();
    const wrapper = cardWrapper(BOLT);
    expectNoSlotStyling(wrapper);
    const mark = screen.getByText("All targets illegal").closest('[aria-hidden="true"]')!;
    expect(mark.className).not.toContain("rounded-[8px]");
    expect(mark.className).not.toContain("border-[rgba(255,255,255,0.55)]");
    const markWrapper = mark.parentElement!;
    expect(markWrapper.className).toContain("z-40");
    expect(markWrapper.className).toContain("pointer-events-none");
  });

  it("never greys or marks a live card for a cue alone", () => {
    renderEntry(lightningBolt, { live: true, groupedObjectIds: [BOLT, 82] });

    act(() => {
      showTargetsIllegalCue({ key: "bolt-recast", objectId: BOLT, mode: "slot" });
      showTargetsIllegalCue({ key: "member-held-elsewhere", objectId: 82, mode: "slot" });
    });

    expect(screen.queryByText("All targets illegal")).toBeNull();
    expectNoSlotStyling(cardWrapper(BOLT));
  });

  it("does nothing for another entry's cue or a notice cue", () => {
    renderEntry(lightningBolt);

    act(() => {
      showTargetsIllegalCue({ key: "kavu-fizzle-1", objectId: FLAMETONGUE, mode: "slot" });
      showTargetsIllegalCue({
        key: "bolt-notice-1",
        objectId: BOLT,
        mode: "notice",
        rect: { left: 10, top: 20, width: 112, height: 156 },
      });
    });

    expect(screen.queryByText("All targets illegal")).toBeNull();
    expectNoSlotStyling(cardWrapper(BOLT));
  });

  it("paints the mark above the card's chips while letting them take pointer events", () => {
    renderEntry(lightningBolt, {
      details: {
        source_name: "Lightning Bolt",
        kind_label: "Spell",
        targets: [{ target: { Object: BEARS_OBJECT }, label: "Grizzly Bears" }],
        paid: [{ type: "ManaSpent", data: { amount: 1 } }],
      },
    });
    expect(screen.getByTestId("stack-paid-chip")).toBeInTheDocument();
    expect(screen.getByTestId("stack-targets-chip")).toBeInTheDocument();

    act(() => {
      showTargetsIllegalCue({ key: "bolt-chips", objectId: BOLT, mode: "slot" });
    });

    const mark = screen.getByText("All targets illegal").closest('[aria-hidden="true"]')!;
    const markWrapper = mark.parentElement!;
    expect(markWrapper.className).toContain("z-40");
    expect(markWrapper.className).toContain("pointer-events-none");
    expect(screen.getByTestId("stack-paid-chip")).toBeInTheDocument();
    expect(screen.getByTestId("stack-targets-chip")).toBeInTheDocument();
  });

  it("shows neither the styling nor the mark under reduced motion", () => {
    motionState.reduced = true;
    renderEntry(lightningBolt);

    act(() => {
      showTargetsIllegalCue({ key: "bolt-fizzle-reduced", objectId: BOLT, mode: "slot" });
    });

    expect(screen.queryByText("All targets illegal")).toBeNull();
    expectNoSlotStyling(cardWrapper(BOLT));
  });
});
