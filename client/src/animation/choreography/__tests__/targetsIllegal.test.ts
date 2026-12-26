import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent } from "../../../adapter/types.ts";
import { flightVeilCovers, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import {
  getTargetsIllegalCuesSnapshot,
  resetTargetsIllegalCues,
  targetsIllegalHoldFor,
  TARGETS_ILLEGAL_HOLD_MS,
} from "../../targetsIllegalCues.ts";
import type { ChoreographyContext, ClassicPresenter } from "../../presenters/types.ts";
import type { StepEffect } from "../../types.ts";
import { presentEffect } from "../index.ts";
import { splitTrailingReports } from "../targetsIllegal.ts";

const BOLT = 70;

const event: GameEvent = {
  type: "StackResolved",
  data: { object_id: BOLT, outcome: "AllTargetsIllegal" },
};

function effect(targetsIllegalPacing = 1): StepEffect {
  return { event, duration: 0, displayOnly: true, targetsIllegalPacing };
}

function context(overrides: Partial<ChoreographyContext> = {}): ChoreographyContext {
  return {
    stepEffects: [],
    owningStepMs: 0,
    snapshotSeq: 0,
    pace: 1,
    vfxQuality: "full",
    reduceMotion: false,
    classic: {} as ClassicPresenter,
    cardVfx: { available: false, present: vi.fn(), presentBlow: () => () => {} },
    ...overrides,
  };
}

function mountEntry({
  id = BOLT,
  left = 100,
  top = 100,
  width = 80,
  height = 120,
  grouped,
  departing = false,
  parent = document.body,
}: {
  id?: number;
  left?: number;
  top?: number;
  width?: number;
  height?: number;
  grouped?: string;
  departing?: boolean;
  parent?: HTMLElement;
} = {}): HTMLElement {
  const entry = document.createElement("div");
  entry.setAttribute("data-stack-entry", String(id));
  if (grouped) entry.setAttribute("data-grouped-ids", grouped);
  if (departing) entry.setAttribute("data-stack-departing", "");
  entry.getBoundingClientRect = () => new DOMRect(left, top, width, height);
  parent.append(entry);
  return entry;
}

beforeEach(() => {
  vi.useFakeTimers();
  resetTargetsIllegalCues();
  useGameStore.getState().reset();
  useGameStore.setState({ lastCommittedSeq: 0 });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1000 });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
});

afterEach(() => {
  resetTargetsIllegalCues();
  useGameStore.getState().reset();
  document.body.replaceChildren();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("targetsIllegal presenter", () => {
  it("holds a visible stack card and always returns false", () => {
    mountEntry();
    expect(presentEffect(effect(), context())).toBe(false);

    expect(getTargetsIllegalCuesSnapshot()).toEqual([
      expect.objectContaining({ objectId: BOLT, mode: "slot" }),
    ]);
    expect(targetsIllegalHoldFor(BOLT)).toBeDefined();
    expect(useAnimationStore.getState().flightVeilScopes.get(BOLT)?.has("except-Stack")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Graveyard")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Stack")).toBe(false);
  });

  it("does not hide a source permanent under an ability's stack-entry id", () => {
    const SOURCE = 150;
    const ABILITY_ENTRY = 151;
    mountEntry({ id: ABILITY_ENTRY });

    expect(presentEffect({
      event: { type: "StackResolved", data: { object_id: ABILITY_ENTRY, outcome: "AllTargetsIllegal" } },
      duration: 0,
      displayOnly: true,
      targetsIllegalPacing: 1,
    }, context())).toBe(false);

    expect(targetsIllegalHoldFor(ABILITY_ENTRY)).toBeDefined();
    expect(flightVeilCovers(useAnimationStore.getState(), SOURCE, "Battlefield")).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), ABILITY_ENTRY, "Stack")).toBe(false);
  });

  it("shows nothing when the card is absent, departing, or collapsed out of the DOM", () => {
    expect(presentEffect(effect(), context())).toBe(false);
    mountEntry({ departing: true });
    expect(presentEffect(effect(), context())).toBe(false);
    document.body.replaceChildren();
    const tab = document.createElement("button");
    tab.setAttribute("data-testid", "stack-collapsed-tab");
    document.body.append(tab);
    expect(presentEffect(effect(), context())).toBe(false);

    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });

  it("finds a grouped entry that contains the object id", () => {
    mountEntry({ id: 99, grouped: `99 ${BOLT}` });
    expect(presentEffect(effect(), context())).toBe(false);

    expect(getTargetsIllegalCuesSnapshot()).toEqual([
      expect.objectContaining({ objectId: BOLT, mode: "slot" }),
    ]);
  });

  it("shows nothing when the card has less than 8px visible in either direction", () => {
    mountEntry({ left: -75, width: 80 });
    expect(presentEffect(effect(), context())).toBe(false);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);

    document.body.replaceChildren();
    const clipper = document.createElement("div");
    clipper.style.overflowX = "hidden";
    clipper.style.overflowY = "hidden";
    clipper.getBoundingClientRect = () => new DOMRect(100, 100, 7, 120);
    document.body.append(clipper);
    mountEntry({ parent: clipper });
    expect(presentEffect(effect(), context())).toBe(false);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);

    document.body.replaceChildren();
    const wideEnough = document.createElement("div");
    wideEnough.style.overflowX = "hidden";
    wideEnough.style.overflowY = "hidden";
    wideEnough.getBoundingClientRect = () => new DOMRect(100, 100, 8, 120);
    document.body.append(wideEnough);
    mountEntry({ parent: wideEnough });
    expect(presentEffect(effect(), context())).toBe(false);
    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);
  });

  it("shows a notice with the card's rect in reduced motion and starts no hold", () => {
    mountEntry({ left: 40, top: 50, width: 80, height: 120 });
    expect(presentEffect(effect(), context({ reduceMotion: true }))).toBe(false);

    expect(getTargetsIllegalCuesSnapshot()).toEqual([
      expect.objectContaining({
        objectId: BOLT,
        mode: "notice",
        rect: { left: 40, top: 50, width: 80, height: 120 },
      }),
    ]);
    expect(targetsIllegalHoldFor(BOLT)).toBeUndefined();
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Graveyard")).toBe(false);
  });

  it("shows nothing at speed 0, pace 0, or an aborted lifetime", () => {
    mountEntry();
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    expect(presentEffect(effect(), context())).toBe(false);
    usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
    expect(presentEffect(effect(), context({ pace: 0 }))).toBe(false);
    const controller = new AbortController();
    controller.abort();
    expect(presentEffect(effect(), context({ presentationLifetime: controller.signal }))).toBe(false);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });

  it("scales the hold with context pace and targetsIllegalPacing", () => {
    mountEntry();
    expect(presentEffect(effect(0.5), context({ pace: 1, snapshotSeq: 1 }))).toBe(false);
    useGameStore.setState({ lastCommittedSeq: 1 });

    vi.advanceTimersByTime(TARGETS_ILLEGAL_HOLD_MS * 0.5 - 1);
    expect(targetsIllegalHoldFor(BOLT)).toBeDefined();
    vi.advanceTimersByTime(1);
    expect(targetsIllegalHoldFor(BOLT)).toBeUndefined();
  });

  it("clears a live hold when the presentation lifetime aborts", () => {
    mountEntry();
    const controller = new AbortController();
    expect(presentEffect(effect(), context({ presentationLifetime: controller.signal }))).toBe(false);
    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);

    controller.abort();
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Graveyard")).toBe(false);
  });

  it("keeps the hold open past 450 ms until the batch commits", () => {
    mountEntry();
    expect(presentEffect(effect(), context({ snapshotSeq: 7 }))).toBe(false);
    expect(targetsIllegalHoldFor(BOLT)).toBeDefined();

    vi.advanceTimersByTime(TARGETS_ILLEGAL_HOLD_MS + 200);
    expect(targetsIllegalHoldFor(BOLT)).toBeDefined();
    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);

    useGameStore.setState({ lastCommittedSeq: 7 });
    expect(targetsIllegalHoldFor(BOLT)).toBeUndefined();
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });

  it("moves a report-only step into the timed step after it and splits off trailing ones", () => {
    const reportStep = () => ({ effects: [effect()], duration: 0 });
    const timedStep = () => ({
      effects: [{ event: { type: "TokenCreated", data: { object_id: 99, name: "Squirrel", source_id: 1 } } as const, duration: 300 }],
      duration: 300,
    });
    const steps = [timedStep(), reportStep(), timedStep(), reportStep()];

    const { timed, reports } = splitTrailingReports(steps);
    expect(timed).toEqual([steps[0], { effects: [...steps[1].effects, ...steps[2].effects], duration: 300 }]);
    expect(reports).toEqual([steps[3]]);
  });

  it("ends at once when a later board puts the same object back on the stack", () => {
    mountEntry();
    expect(presentEffect(effect(), context({ snapshotSeq: 7 }))).toBe(false);
    useGameStore.setState({ gameState: buildGameState({ stack: [] }), lastCommittedSeq: 7 });
    vi.advanceTimersByTime(100);
    expect(targetsIllegalHoldFor(BOLT)).toBeDefined();

    useGameStore.setState({
      gameState: buildGameState({ stack: [buildStackEntry({ id: BOLT })] }), lastCommittedSeq: 8,
    });
    expect(targetsIllegalHoldFor(BOLT)).toBeUndefined();
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    expect(flightVeilCovers(useAnimationStore.getState(), BOLT, "Graveyard")).toBe(false);
  });

  it("ends at 450 ms when the batch commits before the hold's time", () => {
    mountEntry();
    expect(presentEffect(effect(), context({ snapshotSeq: 7 }))).toBe(false);

    vi.advanceTimersByTime(100);
    useGameStore.setState({ lastCommittedSeq: 7 });
    vi.advanceTimersByTime(TARGETS_ILLEGAL_HOLD_MS - 100 - 1);
    expect(targetsIllegalHoldFor(BOLT)).toBeDefined();
    vi.advanceTimersByTime(1);
    expect(targetsIllegalHoldFor(BOLT)).toBeUndefined();
  });
});
