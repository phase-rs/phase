import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import { StackEntry } from "../StackEntry.tsx";
import {
  resetTargetsIllegalCues,
  showTargetsIllegalCue,
} from "../../../animation/targetsIllegalCues.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import type { GameState, GameObject } from "../../../adapter/types.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";

vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  return { ...actual, useReducedMotion: () => false };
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

const BOLT = 70;
// A spell is its own stack entry: the engine gives both the same id.
const BOLT_OBJECT = BOLT;
const KAVU = 80;
const KAVU_OBJECT = 8;

const bolt = buildStackEntry({
  id: BOLT,
  source_id: BOLT_OBJECT,
  controller: 0,
  kind: { type: "Spell", data: { card_id: 70, ability: { targets: [{ Object: 150 }] } } },
});

const kavu = buildStackEntry({
  id: KAVU,
  source_id: KAVU_OBJECT,
  controller: 0,
  kind: {
    type: "TriggeredAbility",
    data: {
      source_id: KAVU_OBJECT,
      source_name: "Flametongue Kavu",
      description: "When Flametongue Kavu enters, it deals 4 damage to target creature.",
      ability: { targets: [{ Object: 150 }] },
    },
  },
});

const objects: GameObject[] = [
  buildGameObject({
    id: BOLT_OBJECT, card_id: 70, name: "Lightning Bolt", zone: "Stack",
    owner: 0, controller: 0, display_visible_to_viewer: true,
  }),
  buildGameObject({
    id: KAVU_OBJECT, card_id: 71, name: "Flametongue Kavu", zone: "Battlefield",
    owner: 0, controller: 0, display_visible_to_viewer: true,
  }),
];

const heldState: GameState = buildGameState({
  objects: buildObjectMap(...objects),
  stack: [bolt, kavu],
  derived: { stack_revealed_cards: { [String(BOLT)]: ["Grizzly Bears"] } },
});

const emptyStoreState: GameState = buildGameState({ objects: {}, stack: [] });
const cardSize = { width: 112, height: 156 };

function entryNode(id: number) {
  return document.querySelector<HTMLElement>(`[data-stack-entry="${id}"]`)!;
}

function cardWrapper(id: number) {
  return entryNode(id).querySelector<HTMLElement>("div.overflow-hidden")!;
}

beforeEach(() => {
  useGameStore.getState().reset();
  useUiStore.setState(useUiStore.getInitialState());
  usePreferencesStore.setState({ ...usePreferencesStore.getInitialState(), animationSpeedMultiplier: 1 });
  act(() => useAnimationStore.getState().clearQueue());
  resetTargetsIllegalCues();
  useGameStore.setState({ gameState: emptyStoreState, waitingFor: emptyStoreState.waiting_for });
});

afterEach(() => {
  cleanup();
  resetTargetsIllegalCues();
  act(() => useAnimationStore.getState().clearQueue());
  useGameStore.getState().reset();
});

describe("StackEntry held picture", () => {
  it("reads its face from heldState when the live objects are gone", () => {
    render(
      <StackEntry entry={bolt} index={0} isTop cardSize={cardSize} heldState={heldState} />,
    );

    const node = entryNode(BOLT);
    expect(node.getAttribute("aria-label")).toContain("Lightning Bolt");
    expect(screen.getByTestId("stack-revealed-cards")).toHaveTextContent("Grizzly Bears");
    expect(node).toHaveAttribute("inert");
    expect(node).toHaveAttribute("aria-hidden", "true");
    expect(node).toHaveAttribute("data-stack-departing", "");
    expect(node).not.toHaveAttribute("data-card-hover");
    expect(node.style.pointerEvents).toBe("none");
    expect(screen.queryByTestId("stack-callout")).toBeNull();
  });

  it("ignores a flight veil while its slot cue is live and applies it in the same render the cue ends", () => {
    render(
      <StackEntry entry={bolt} index={0} isTop cardSize={cardSize} heldState={heldState} />,
    );
    const node = entryNode(BOLT);
    let removeCue!: () => void;

    act(() => {
      useAnimationStore.getState().veilFlight(BOLT, "Stack");
      removeCue = showTargetsIllegalCue({ key: "bolt-hold", objectId: BOLT, mode: "slot" });
    });
    expect(node.style.visibility).not.toBe("hidden");
    expect(screen.getByText("All targets illegal")).toBeInTheDocument();

    act(() => removeCue());
    expect(node.style.visibility).toBe("hidden");
  });

  it("loses the grey and the mark when an ability's cue ends", () => {
    render(
      <StackEntry entry={kavu} index={0} isTop cardSize={cardSize} heldState={heldState} />,
    );
    const wrapper = cardWrapper(KAVU);
    let removeCue!: () => void;

    act(() => {
      removeCue = showTargetsIllegalCue({ key: "kavu-hold", objectId: KAVU, mode: "slot" });
    });
    expect(wrapper.style.filter).toBe("grayscale(1) brightness(0.72)");
    expect(screen.getByText("All targets illegal")).toBeInTheDocument();

    act(() => removeCue());
    expect(wrapper.style.filter).toBe("");
    expect(wrapper.style.transform).toBe("");
    expect(screen.queryByText("All targets illegal")).toBeNull();
  });

  it("renders an ordinary live entry identically with no cue", () => {
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(...objects), stack: [bolt] }),
      waitingFor: buildGameState().waiting_for,
    });
    render(<StackEntry entry={bolt} index={0} isTop cardSize={cardSize} />);
    const node = entryNode(BOLT);
    expect(node).not.toHaveAttribute("inert");
    expect(node).not.toHaveAttribute("aria-hidden");
    expect(node).not.toHaveAttribute("data-stack-departing");
    expect(node).toHaveAttribute("data-card-hover", "true");
    expect(node.style.pointerEvents).toBe("");
    expect(node.getAttribute("aria-label")).toContain("Lightning Bolt");
  });
});
