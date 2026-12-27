// A batch that takes a pile apart over several steps, through the real
// normalizer, Director, stores and slide. Only the renderer behind the
// presenter is a recorder.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, ObjectId, Zone } from "../../../adapter/types.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePileLossStore } from "../../../stores/pileLossStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { type AnimateCall, boxed, choreographyContext, pileOnBoard, recordAnimations, runeclawBear } from "../../../test/helpers/pileOnBoard.ts";
import { director } from "../../director.ts";
import { normalizeEvents } from "../../eventNormalizer.ts";
import { cancelPresentationTails } from "../../presentationTail.ts";
import { presentEffect } from "../index.ts";

const SEQ = 1;
const range = (from: number, count: number) => Array.from({ length: count }, (_, index) => from + index);
const moved = (id: ObjectId, to: Zone, from: Zone = "Battlefield"): GameEvent =>
  ({ type: "ZoneChanged", data: { object_id: id, from, to } });
const destroyed = (id: ObjectId): GameEvent => ({ type: "CreatureDestroyed", data: { object_id: id, source_id: 50 } });
/** A visible event in between, which the normalizer gives a step of its own. */
const ping: GameEvent = { type: "DamageDealt", data: { source_id: 50, target: { Player: 0 }, amount: 1, is_combat: false } };

let animations: AnimateCall[];
let detach: () => void;
let harness: ReturnType<typeof choreographyContext>;
const quietPosition = vi.fn(() => null);
const leaves = ({ type, data }: { type: string; data?: unknown }) => type === "CreatureDestroyed" || type === "PermanentSacrificed"
  || (type === "ZoneChanged" && (data as { from?: Zone }).from === "Battlefield");
const slides = () => [...new Set(animations.map(({ target }) => target))]
  .filter((target) => target.matches("[data-pile-loss]")).map((target) => target.textContent);
const offTheCount = () => [...usePileLossStore.getState().departedIds].sort();

/** Plays the batch to its end, before its snapshot commits. */
async function play(events: GameEvent[]) {
  const steps = normalizeEvents(events);
  const played = vi.fn();
  void director.play({ steps, snapshotSeq: SEQ, state: buildGameState() }).then(played);
  await vi.advanceTimersByTimeAsync(20_000);
  expect(played).toHaveBeenCalledTimes(1);
  return steps;
}

beforeEach(() => {
  vi.useFakeTimers();
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1000 });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
  animations = recordAnimations();
  quietPosition.mockClear();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  useAnimationStore.getState().clearQueue();
  useAnimationStore.setState({ presentationSnapshotSeq: 0, abandonedSnapshotSeq: 0 });
  harness = choreographyContext();
  Object.assign(harness.context.classic, { quietRemovalPosition: quietPosition });
  // What the overlay does with each step it is given.
  const detachPresenter = director.attachPresenter();
  const unsubscribe = useAnimationStore.subscribe(({ activeStep }, previous) => {
    if (!activeStep || activeStep === previous.activeStep) return;
    queueMicrotask(() => {
      const context = { ...harness.context, stepEffects: activeStep.effects, owningStepMs: activeStep.duration, snapshotSeq: SEQ };
      for (const effect of activeStep.effects) if (leaves(effect.event)) presentEffect(effect, context);
      director.presented(activeStep);
    });
  });
  detach = () => {
    unsubscribe();
    detachPresenter();
  };
});

afterEach(() => {
  detach();
  director.abandon();
  cancelPresentationTails();
  useGameStore.setState((state) => ({ gameSessionGeneration: state.gameSessionGeneration + 1 }));
  useGameStore.getState().reset();
  document.body.replaceChildren();
  vi.useRealTimers();
});

function board(ids: ObjectId[]) {
  useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(...ids.map(runeclawBear)) }), lastCommittedSeq: 0 });
  pileOnBoard(ids);
}

it("flies to the arriving card's slot as the viewer's hand refans after the commit", () => {
  const bear = gameObjectFactory.named("Runeclaw Bear").creature(2, 2).ownedBy(0).onBattlefield();
  const returning = bear.withId(100);
  const survivors = [bear.withId(101).build(), bear.withId(102).build()];
  useGameStore.setState({
    gameState: gameStateFactory.withPlayers(0, 1).withObjects(returning.build(), ...survivors).build(),
    lastCommittedSeq: 0,
  });
  pileOnBoard([100, 101, 102]);
  const hand = boxed(document.createElement("div"), new DOMRect(500, 600, 200, 150));
  hand.dataset.drawHand = "0";
  document.body.append(hand);

  const effect = { event: moved(100, "Hand"), duration: 400 };
  expect(presentEffect(effect, { ...harness.context, stepEffects: [effect] })).toBe(true);
  vi.advanceTimersByTime(400);
  const flight = animations.filter(({ target, frames }) =>
    target.matches("[data-pile-slide] > div") && "transform" in frames[0]).at(-1)!;
  expect(flight.frames.at(-1)?.transform).toContain("translate(568.5px, 631px)");

  const live = boxed(document.createElement("div"), new DOMRect(680, 610, 63, 88));
  live.dataset.drawHandCard = "100";
  hand.append(live);
  useGameStore.setState({
    gameState: gameStateFactory.withPlayers(0, 1).withObjects(returning.inHand().build(), ...survivors).build(),
    lastCommittedSeq: SEQ,
  });
  vi.advanceTimersByTime(32);
  expect(flight.frames.at(-1)?.transform).toContain("translate(680px, 610px)");

  boxed(live, new DOMRect(710, 620, 63, 88));
  vi.advanceTimersByTime(32);
  expect(flight.frames.at(-1)?.transform).toContain("translate(710px, 620px)");
});

describe("one batch, several steps, one pile", () => {
  it("shows no slide when a pile that left whole is reported in part later, and its death once", async () => {
    const ids = range(100, 5);
    board(ids);
    const steps = await play([...ids.map((id) => moved(id, "Exile")), ping, destroyed(100), destroyed(101)]);
    expect(steps).toHaveLength(3);
    expect(slides()).toEqual([]);
    expect(harness.queuePendingDeath).toHaveBeenCalledTimes(1);
  });

  it("does not repeat a card whose slide came before its report", async () => {
    board(range(100, 5));
    await play([moved(100, "Exile"), ping, destroyed(100)]);
    expect(slides()).toEqual(["−1"]);
    expect(harness.queuePendingDeath).not.toHaveBeenCalled();
    expect(offTheCount()).toEqual([100]);
  });

  it("gives the last card today's look after the others slid out, and counts it too", async () => {
    const ids = range(100, 6);
    board(ids);
    await play([
      ...ids.slice(0, 5).flatMap((id) => [moved(id, "Graveyard"), destroyed(id)]), ping,
      moved(105, "Graveyard"), destroyed(105),
    ]);
    expect(slides()).toEqual(["−5"]);
    expect(harness.queuePendingDeath).toHaveBeenCalledTimes(1);
    expect(offTheCount()).toEqual(ids);
    useGameStore.setState({ lastCommittedSeq: SEQ });
    expect(offTheCount()).toEqual([]);
  });

  it("shows a card that leaves, returns and leaves again each time", async () => {
    board(range(100, 5));
    await play([moved(100, "Exile"), moved(100, "Battlefield", "Exile"), moved(100, "Exile")]);
    expect(slides()).toEqual(["−1"]);
    // The second time it leaves from the board as a card of its own, by main's own look.
    expect(quietPosition).toHaveBeenCalledTimes(1);
    expect(offTheCount()).toEqual([100]);
  });
});
