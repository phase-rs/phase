import { StrictMode, act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import { TargetsIllegalAnnouncer } from "../TargetsIllegalAnnouncer.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import type {
  GameEvent,
  GameObject,
  GameState,
  ObjectId,
  StackEntry as StackEntryType,
  StackEntryDisplay,
  StackResolutionOutcome,
} from "../../../adapter/types.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";

const BOLT = 80;
const FLAMETONGUE = 81;
const BOLT_OBJECT = 7;
const FLAMETONGUE_OBJECT = 8;
const BEARS_OBJECT = 9;

const lightningBolt = buildStackEntry({
  id: BOLT,
  source_id: BOLT_OBJECT,
  controller: 0,
  kind: { type: "Spell", data: { card_id: 70, ability: { targets: [] } } },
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
      ability: { targets: [] },
    },
  },
});

const objects: GameObject[] = [
  buildGameObject({ id: BOLT_OBJECT, card_id: 70, name: "Lightning Bolt", zone: "Stack" }),
  buildGameObject({ id: FLAMETONGUE_OBJECT, card_id: 71, name: "Flametongue Kavu", zone: "Battlefield" }),
  buildGameObject({ id: BEARS_OBJECT, card_id: 72, name: "Grizzly Bears", zone: "Battlefield" }),
];

function resolved(objectId: ObjectId, outcome?: StackResolutionOutcome): GameEvent {
  const data: { object_id: ObjectId; outcome?: StackResolutionOutcome } =
    outcome === undefined ? { object_id: objectId } : { object_id: objectId, outcome };
  return { type: "StackResolved", data };
}

function stateWith(
  stack: StackEntryType[],
  details?: Record<string, StackEntryDisplay>,
  objectList: GameObject[] = objects,
): GameState {
  return buildGameState({
    objects: buildObjectMap(...objectList),
    stack,
    ...(details ? { derived: { stack_entry_details: details } } : {}),
  });
}

function commit(state: GameState, events: GameEvent[]): void {
  act(() => {
    useGameStore.setState({ gameState: state, events });
  });
}

const region = () => screen.getByRole("status");

const lines = () =>
  Array.from(region().querySelectorAll("span"), (line) => line.textContent);

beforeEach(() => {
  vi.useFakeTimers();
  useGameStore.getState().reset();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
  vi.useRealTimers();
});

describe("TargetsIllegalAnnouncer", () => {
  it.each([
    ["Resolved", false],
    ["InterveningIfFalse", false],
    ["NoLegalTarget", false],
    ["Countered", false],
    [undefined, false],
    ["AllTargetsIllegal", true],
  ] as const)("only speaks for AllTargetsIllegal (outcome %s)", (outcome, speaks) => {
    useGameStore.setState({ gameState: stateWith([lightningBolt]), events: [] });
    render(<TargetsIllegalAnnouncer />);

    commit(stateWith([]), [resolved(lightningBolt.id, outcome)]);

    expect(lines()).toEqual(speaks ? ["Lightning Bolt: all targets illegal"] : []);
  });

  it("speaks once under StrictMode and across re-renders of the same events array", () => {
    useGameStore.setState({ gameState: stateWith([lightningBolt]), events: [] });
    const { rerender } = render(
      <StrictMode>
        <TargetsIllegalAnnouncer />
      </StrictMode>,
    );
    const events = [resolved(lightningBolt.id, "AllTargetsIllegal")];

    commit(stateWith([]), events);
    expect(lines()).toEqual(["Lightning Bolt: all targets illegal"]);

    rerender(
      <StrictMode>
        <TargetsIllegalAnnouncer />
      </StrictMode>,
    );
    commit(stateWith([]), events);
    expect(lines()).toEqual(["Lightning Bolt: all targets illegal"]);
  });

  it("speaks the same card twice in a row", () => {
    useGameStore.setState({ gameState: stateWith([lightningBolt]), events: [] });
    render(<TargetsIllegalAnnouncer />);

    commit(stateWith([]), [resolved(lightningBolt.id, "AllTargetsIllegal")]);
    expect(lines()).toEqual(["Lightning Bolt: all targets illegal"]);

    // Not atomic, so a second line does not make the first one be read again.
    expect(screen.getByRole("status")).toHaveAttribute("aria-atomic", "false");
    commit(stateWith([lightningBolt]), []);
    commit(stateWith([]), [resolved(lightningBolt.id, "AllTargetsIllegal")]);
    expect(lines()).toEqual([
      "Lightning Bolt: all targets illegal",
      "Lightning Bolt: all targets illegal",
    ]);
  });

  it("speaks one line for each target-illegal resolution in a commit", () => {
    const details = {
      [String(flametongueKavu.id)]: { source_name: "Flametongue Kavu", kind_label: "Triggered" },
    };
    useGameStore.setState({
      gameState: stateWith([lightningBolt, flametongueKavu], details),
      events: [],
    });
    render(<TargetsIllegalAnnouncer />);

    commit(stateWith([]), [
      resolved(lightningBolt.id, "AllTargetsIllegal"),
      resolved(flametongueKavu.id, "AllTargetsIllegal"),
    ]);

    expect(lines()).toEqual([
      "Lightning Bolt: all targets illegal",
      "Flametongue Kavu: all targets illegal",
    ]);
  });

  it("takes the name from stack_entry_details.source_name first", () => {
    useGameStore.setState({
      gameState: stateWith(
        [lightningBolt],
        { [String(lightningBolt.id)]: { source_name: "Lightning Bolt", kind_label: "Spell" } },
        [],
      ),
      events: [],
    });
    render(<TargetsIllegalAnnouncer />);

    commit(stateWith([], undefined, []), [resolved(lightningBolt.id, "AllTargetsIllegal")]);

    expect(lines()).toEqual(["Lightning Bolt: all targets illegal"]);
  });

  it("falls back to the entry's own source_name when details are absent", () => {
    useGameStore.setState({ gameState: stateWith([flametongueKavu], undefined, []), events: [] });
    render(<TargetsIllegalAnnouncer />);

    commit(stateWith([], undefined, []), [resolved(flametongueKavu.id, "AllTargetsIllegal")]);

    expect(lines()).toEqual(["Flametongue Kavu: all targets illegal"]);
  });

  it("falls back to the object name for a spell with no details", () => {
    useGameStore.setState({ gameState: stateWith([lightningBolt]), events: [] });
    render(<TargetsIllegalAnnouncer />);

    commit(stateWith([]), [resolved(lightningBolt.id, "AllTargetsIllegal")]);

    expect(lines()).toEqual(["Lightning Bolt: all targets illegal"]);
  });

  it("announces the bare phrase when the resolved entry has no known name", () => {
    useGameStore.setState({ gameState: stateWith([], undefined, []), events: [] });
    render(<TargetsIllegalAnnouncer />);

    commit(stateWith([], undefined, []), [resolved(999, "AllTargetsIllegal")]);

    expect(lines()).toEqual(["All targets illegal"]);
  });

  it("consumes the events present at a new game session boundary silently", () => {
    useGameStore.setState({ gameState: stateWith([lightningBolt]), events: [] });
    render(<TargetsIllegalAnnouncer />);
    const generation = useGameStore.getState().gameSessionGeneration;

    act(() => {
      useGameStore.setState({
        gameState: stateWith([]),
        events: [resolved(lightningBolt.id, "AllTargetsIllegal")],
        gameSessionGeneration: generation + 1,
      });
    });

    expect(lines()).toEqual([]);
  });

  it("clears the text after 5 seconds", () => {
    useGameStore.setState({ gameState: stateWith([lightningBolt]), events: [] });
    render(<TargetsIllegalAnnouncer />);
    commit(stateWith([]), [resolved(lightningBolt.id, "AllTargetsIllegal")]);

    act(() => {
      vi.advanceTimersByTime(4999);
    });
    expect(lines()).toEqual(["Lightning Bolt: all targets illegal"]);
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(lines()).toEqual([]);
  });

  it("clears its pending clear timer on unmount", () => {
    useGameStore.setState({ gameState: stateWith([lightningBolt]), events: [] });
    const { unmount } = render(<TargetsIllegalAnnouncer />);
    commit(stateWith([]), [resolved(lightningBolt.id, "AllTargetsIllegal")]);

    expect(vi.getTimerCount()).toBe(1);
    unmount();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("announces the same way at animation speed 0", () => {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    useGameStore.setState({ gameState: stateWith([lightningBolt]), events: [] });
    render(<TargetsIllegalAnnouncer />);

    commit(stateWith([]), [resolved(lightningBolt.id, "AllTargetsIllegal")]);

    expect(lines()).toEqual(["Lightning Bolt: all targets illegal"]);
  });
});
