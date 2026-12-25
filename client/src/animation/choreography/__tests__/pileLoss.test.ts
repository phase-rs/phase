import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, ObjectId, Zone } from "../../../adapter/types.ts";
import type { PileSlideEvents, PileSlidePlan, PileSlideRequest } from "../../../components/animation/pileSlide.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { heldPictureFor, usePileLossStore } from "../../../stores/pileLossStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { boxed, choreographyContext, pileOnBoard, runeclawBear } from "../../../test/helpers/pileOnBoard.ts";
import { normalizeEvents } from "../../eventNormalizer.ts";
import type { ChoreographyContext } from "../../presenters/types.ts";
import type { StepEffect } from "../../types.ts";
import { presentEffect } from "../index.ts";

const slides: (PileSlideRequest & PileSlideEvents)[] = [];
const board = vi.hoisted(() => ({ measurable: true, picture: null as HTMLCanvasElement | null }));
vi.mock("../../../components/animation/pileSlide.ts", () => ({
  pilePicture: () => board.picture,
  planPileSlide: (request: PileSlideRequest) => (board.measurable ? request : null),
  playPileSlide: (plan: PileSlidePlan, events: PileSlideEvents) => void slides.push({ ...plan, ...events }),
}));

const SOURCE = 50;
const range = (from: number, count: number) => Array.from({ length: count }, (_, index) => from + index);

const destroyed = (id: ObjectId, source: ObjectId | null = SOURCE): GameEvent =>
  ({ type: "CreatureDestroyed", data: { object_id: id, source_id: source } });
const moved = (id: ObjectId, to: Zone): GameEvent =>
  ({ type: "ZoneChanged", data: { object_id: id, from: "Battlefield", to } });
const effects = (...events: GameEvent[]): StepEffect[] => events.map((event) => ({ event, duration: 400 }));

function seed(objects: GameObject[]) {
  useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(...objects) }), lastCommittedSeq: 0 });
}

function present(stepEffects: StepEffect[], overrides: Partial<ChoreographyContext> = {}) {
  const harness = choreographyContext({ stepEffects, ...overrides });
  return { ...harness, shown: stepEffects.map((effect) => presentEffect(effect, harness.context)) };
}

beforeEach(() => {
  vi.useFakeTimers();
  slides.length = 0;
  board.measurable = true;
  board.picture ??= document.createElement("canvas");
  useAnimationStore.setState({ presentationSnapshotSeq: 0, abandonedSnapshotSeq: 0 });
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
});

afterEach(() => {
  for (const slide of slides) slide.onFinish();
  useGameStore.setState((state) => ({ gameSessionGeneration: state.gameSessionGeneration + 1 }));
  useGameStore.getState().reset();
  document.body.replaceChildren();
  // A pile's picture is held for a moment after its claim ends.
  vi.runAllTimers();
  vi.useRealTimers();
});

describe("part of a pile leaves", () => {
  it("shows one card for six of twelve, and what stays is what was shown less what left", () => {
    const ids = range(100, 12);
    seed(ids.map(runeclawBear));
    const { pile, count } = pileOnBoard(ids);
    const { shown, explosion, queuePendingDeath } = present(effects(...range(103, 6).flatMap((id) => [destroyed(id), moved(id, "Graveyard")])));
    expect(slides).toHaveLength(1);
    expect(slides[0]).toMatchObject({ lost: 6, remaining: 6, departure: { look: "shatter" }, still: false });
    expect(slides[0].pile).toBe(pile);
    expect(slides[0].count).toBe(count);
    expect(shown.every(Boolean)).toBe(true);
    expect(explosion).not.toHaveBeenCalled();
    expect(queuePendingDeath).not.toHaveBeenCalled();
  });

  it("slides for a pile of three, leaving two behind", () => {
    const ids = range(100, 3);
    seed(ids.map(runeclawBear));
    pileOnBoard(ids);
    present(effects(destroyed(100)));
    expect(slides.map(({ lost, remaining }) => [lost, remaining])).toEqual([[1, 2]]);
  });

  it("takes the count down when the card departs, not when the step starts", () => {
    const ids = range(100, 5);
    seed(ids.map(runeclawBear));
    pileOnBoard(ids);
    present(effects(destroyed(100)));
    expect(usePileLossStore.getState().departedIds.size).toBe(0);
    slides[0].onDepart();
    expect([...usePileLossStore.getState().departedIds]).toEqual([100]);
    // The survivors take over the pile's tile, whichever of them comes to the front.
    expect(ids.map((id) => heldPictureFor(id) !== undefined)).toEqual([false, true, true, true, true]);
    expect(heldPictureFor(101)?.picture).toBe(board.picture);
  });

  it("counts what the engine's own step reports, through the normalizer", () => {
    const ids = range(100, 8);
    seed(ids.map(runeclawBear));
    pileOnBoard(ids);
    // The engine reports each move just before the destruction it belongs to.
    for (const step of normalizeEvents(range(100, 3).flatMap((id) => [moved(id, "Graveyard"), destroyed(id)]))) present(step.effects);
    expect(slides.map(({ lost, remaining }) => [lost, remaining])).toEqual([[3, 5]]);
  });

  it.each([
    ["Exile", [moved(100, "Exile")], "exile"],
    ["Hand", [moved(100, "Hand")], "flight"],
    ["a destruction replaced by exile", [destroyed(100), moved(100, "Exile")], "exile"],
    ["a sacrifice", [{ type: "PermanentSacrificed", data: { object_id: 100, player_id: 1 } } as GameEvent, moved(100, "Graveyard")], "sacrifice"],
    ["an unreported move to the graveyard", [moved(100, "Graveyard")], "flight"],
  ] as const)("leaves as its own move looks: %s", (_name, events, look) => {
    const ids = range(100, 5);
    seed(ids.map(runeclawBear));
    pileOnBoard(ids);
    present(effects(...events));
    expect(slides).toHaveLength(1);
    expect(slides[0].departure.look).toBe(look);
  });

  it("flies a card returned to hand to where the hand is", () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1000 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    const ids = range(100, 5);
    seed(ids.map(runeclawBear));
    pileOnBoard(ids);
    const hand = boxed(document.createElement("div"), new DOMRect(500, 600, 60, 84));
    hand.dataset.drawHand = "1";
    document.body.append(hand);
    present(effects(moved(100, "Hand")));
    expect(slides).toHaveLength(1);
    const { departure } = slides[0];
    expect(departure.look).toBe("flight");
    if (departure.look !== "flight") throw new Error("expected a flight");
    expect(departure.to()).toMatchObject({ x: 530, y: 642 });
  });

  it("gives every pile its own card", () => {
    const mine = range(100, 5);
    const theirs = range(200, 6);
    seed([...mine, ...theirs].map(runeclawBear));
    pileOnBoard(mine);
    pileOnBoard(theirs, { left: 600 });
    present(effects(destroyed(100), destroyed(200), destroyed(101), destroyed(205)));
    expect(slides.map(({ lost, remaining }) => [lost, remaining])).toEqual([[2, 3], [2, 4]]);
  });

  it("counts a second loss from what the first one left, before either commits", () => {
    const ids = range(100, 6);
    seed(ids.map(runeclawBear));
    pileOnBoard(ids);
    present(effects(destroyed(100)));
    present(effects(destroyed(101), destroyed(102)));
    expect(slides.map(({ lost, remaining }) => [lost, remaining])).toEqual([[1, 5], [2, 3]]);
  });

  it("does not show a card again when a later step reports what an earlier one showed", () => {
    const ids = range(100, 6);
    seed(ids.map(runeclawBear));
    pileOnBoard(ids);
    present(effects(moved(100, "Exile")));
    const { shown, explosion } = present(effects(destroyed(100)));
    expect(slides).toHaveLength(1);
    expect(shown).toEqual([true]);
    expect(explosion).not.toHaveBeenCalled();
  });

  it("never hides a returned card in the hand it lands in", () => {
    const ids = range(100, 5);
    seed(ids.map(runeclawBear));
    pileOnBoard(ids);
    present(effects(moved(100, "Hand")));
    slides[0].onDepart();
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(100)).toBe(false);
  });

  it("keeps off the creatures attacking and blocking", () => {
    const ids = range(100, 5);
    seed(ids.map(runeclawBear));
    useGameStore.setState(({ gameState }) => ({ gameState: { ...gameState!, combat: {
      attackers: [{ object_id: 7 }], blocker_to_attacker: { 8: [7] },
    } as never } }));
    pileOnBoard(ids);
    present(effects(destroyed(100)));
    expect([...slides[0].inCombat]).toEqual([7, 8]);
  });

  it("loads no face the viewer may not see", () => {
    const ids = range(100, 5);
    seed(ids.map((id) => ({ ...runeclawBear(id), display_visible_to_viewer: false })));
    pileOnBoard(ids);
    present(effects(destroyed(101)));
    expect(slides[0].face).toBeNull();
    expect(slides[0].color).toBeUndefined();
  });
});

describe("what keeps today's look", () => {
  it.each([
    ["the whole pile", range(100, 5), {}, range(100, 5)],
    ["a pair", range(100, 2), {}, [100]],
    ["a pile without end", range(100, 5), { text: "∞" }, [100]],
  ])("%s", (_name, ids, options, lost) => {
    seed(ids.map(runeclawBear));
    pileOnBoard(ids, options);
    const { queuePendingDeath } = present(effects(...lost.map((id) => destroyed(id))));
    expect(slides).toHaveLength(0);
    expect(queuePendingDeath).toHaveBeenCalled();
  });

  it.each([
    ["to different zones", [moved(100, "Hand"), moved(101, "Exile")]],
    ["one destroyed, one sacrificed", [destroyed(100), { type: "PermanentSacrificed", data: { object_id: 101, player_id: 1 } } as GameEvent]],
  ])("a pile whose cards part ways: %s", (_name, events) => {
    const ids = range(100, 6);
    seed(ids.map(runeclawBear));
    pileOnBoard(ids);
    present(effects(...events));
    expect(slides).toHaveLength(0);
    // Both are gone from the pile all the same: the next loss counts from what is left.
    present(effects(destroyed(102)));
    expect(slides.map(({ lost, remaining }) => [lost, remaining])).toEqual([[1, 3]]);
    slides[0].onDepart();
    expect([...usePileLossStore.getState().departedIds]).toEqual([100, 101, 102]);
  });

  it("a card held in exile by a permanent, which main's dissolve flies to", () => {
    const ids = range(100, 5);
    seed(ids.map(runeclawBear));
    pileOnBoard(ids);
    useAnimationStore.setState({ animationNewState: buildGameState({ derived: { linked_exile_ids: { 9: [100] } } }) });
    try {
      present(effects(moved(100, "Exile")));
      expect(slides).toHaveLength(0);
    } finally {
      useAnimationStore.setState({ animationNewState: null });
    }
  });

  it("a board that cannot be measured", () => {
    const ids = range(100, 5);
    seed(ids.map(runeclawBear));
    pileOnBoard(ids);
    board.measurable = false;
    const { queuePendingDeath } = present(effects(destroyed(100)));
    expect(slides).toHaveLength(0);
    expect(queuePendingDeath).toHaveBeenCalledTimes(1);
  });

  it("speed zero shows no slide", () => {
    const ids = range(100, 5);
    seed(ids.map(runeclawBear));
    pileOnBoard(ids);
    present(effects(destroyed(100)), { pace: 0 });
    expect(slides).toHaveLength(0);
  });
});

describe("the step's clock", () => {
  const exile = (): StepEffect[] => [{ ...effects(moved(100, "Exile"))[0], quietRemoval: { look: "exile", staggerMs: 0 } }];

  beforeEach(() => {
    const ids = range(100, 5);
    seed(ids.map(runeclawBear));
    pileOnBoard(ids);
  });

  it("a quiet departure ends with its card, once", () => {
    const ended = vi.fn();
    const { shown } = present(exile(), { trackQuiet: () => ended });
    expect(shown).toEqual([true]);
    expect(ended).not.toHaveBeenCalled();
    slides[0].onFinish();
    expect(ended).toHaveBeenCalledTimes(1);
  });

  it("reduced motion still says how many left, and adds no wait", () => {
    const trackQuiet = vi.fn(() => () => {});
    const [effect] = exile();
    const { shown } = present([{ ...effect, quietRemovalPacing: 0 }], { reduceMotion: true, trackQuiet });
    expect(slides).toHaveLength(1);
    expect(slides[0].still).toBe(true);
    expect(shown).toEqual([false]);
    expect(trackQuiet).not.toHaveBeenCalled();
  });
});
