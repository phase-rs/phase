import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useAnimationStore } from "../animationStore.ts";
import { useGameStore } from "../gameStore.ts";
import {
  countPileLoss, goneFromPile, heldPictureFor, holdPilePicture, recordPileLoss, refusePileLoss, slidFromPile, usePileLossStore,
} from "../pileLossStore.ts";

const departed = () => [...usePileLossStore.getState().departedIds];
const commit = (lastCommittedSeq: number) => useGameStore.setState({ lastCommittedSeq });
const newGame = () => useGameStore.setState((state) => ({ gameSessionGeneration: state.gameSessionGeneration + 1 }));
const undo = () => useGameStore.setState((state) => ({ rewindCount: state.rewindCount + 1 }));

const NOT_COMMITTED = [
  ["undo", undo],
  ["a new game", newGame],
  ["an abandoned snapshot", () => useAnimationStore.setState({ abandonedSnapshotSeq: 3 })],
] as const;

beforeEach(() => {
  vi.useFakeTimers();
  useAnimationStore.setState({ presentationSnapshotSeq: 0, abandonedSnapshotSeq: 0 });
  commit(0);
});

afterEach(() => {
  // Everything a test recorded ends with its session.
  newGame();
  vi.runAllTimers();
  vi.useRealTimers();
});

describe("cards that have left a pile on screen", () => {
  it("are off its number only once counted, and until their snapshot commits", () => {
    recordPileLoss(3, [1, 2], true);
    expect(goneFromPile(1)).toBe(true);
    expect(departed()).toEqual([]);
    countPileLoss(3, [1, 2]);
    expect(departed()).toEqual([1, 2]);
    commit(2);
    expect(departed()).toEqual([1, 2]);
    commit(3);
    expect(departed()).toEqual([]);
    expect(goneFromPile(1)).toBe(false);
  });

  it("are remembered apart from whether a slide stood for them, batch by batch", () => {
    recordPileLoss(3, [1], false);
    recordPileLoss(4, [2], true);
    expect([goneFromPile(1), slidFromPile(3, 1)]).toEqual([true, false]);
    expect([goneFromPile(2), slidFromPile(4, 2), slidFromPile(3, 2)]).toEqual([true, true, false]);
  });

  it.each(NOT_COMMITTED)("are back after %s, and a late count does not take them off again", (_name, happen) => {
    recordPileLoss(3, [1, 2], true);
    countPileLoss(3, [1]);
    happen();
    countPileLoss(3, [2]);
    expect(departed()).toEqual([]);
  });

  it("add up over quick losses, each released by its own commit", () => {
    recordPileLoss(3, [1], true);
    countPileLoss(3, [1]);
    recordPileLoss(4, [2], true);
    countPileLoss(4, [2]);
    expect(departed()).toEqual([1, 2]);
    commit(3);
    expect(departed()).toEqual([2]);
  });

  it.each([["commits", () => commit(3)], ["is refused", () => refusePileLoss(3)]])(
    "are back with the batch that lost them when it %s, though a later loss counted them too", (_name, settle) => {
      recordPileLoss(3, [1], true);
      recordPileLoss(4, [2], true);
      countPileLoss(4, [1, 2]);
      expect(departed()).toEqual([1, 2]);
      settle();
      expect(departed()).toEqual([2]);
    });

  it("are back once their snapshot is refused, and the cue that ends after it does not take them off again", () => {
    recordPileLoss(3, [1, 2], true);
    holdPilePicture(3, [5], null);
    countPileLoss(3, [1]);
    refusePileLoss(3);
    countPileLoss(3, [1, 2]);
    expect(departed()).toEqual([]);
    expect(goneFromPile(1)).toBe(false);
    expect(heldPictureFor(5)).toBeUndefined();
  });
});

describe("the picture a pile was showing", () => {
  const picture = document.createElement("canvas");
  const hold = (seq: number, survivors: number[], held: HTMLCanvasElement | null) => {
    recordPileLoss(seq, [1], true);
    holdPilePicture(seq, survivors, held);
  };

  it("is there for the survivors for a moment past the commit", () => {
    hold(3, [4, 5], picture);
    commit(3);
    expect(heldPictureFor(5)?.picture).toBe(picture);
    vi.advanceTimersByTime(1000);
    expect(heldPictureFor(5)).toBeUndefined();
  });

  it.each(NOT_COMMITTED)("is gone at once after %s", (_name, happen) => {
    hold(3, [4], picture);
    happen();
    expect(heldPictureFor(4)).toBeUndefined();
  });

  it.each([["an undo", undo], ["a new game", newGame]])("is gone at once after %s that follows the commit", (_name, happen) => {
    hold(3, [4], picture);
    commit(3);
    happen();
    expect(heldPictureFor(4)).toBeUndefined();
  });

  it("outlives a second loss that finds none, by the second one's own commit", () => {
    hold(3, [4, 5], picture);
    hold(4, [5], null);
    expect(heldPictureFor(5)?.picture).toBe(picture);
    commit(3);
    vi.advanceTimersByTime(1000);
    expect(heldPictureFor(4)).toBeUndefined();
    expect(heldPictureFor(5)?.picture).toBe(picture);
  });
});
