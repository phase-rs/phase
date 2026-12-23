import { beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, TargetRef } from "../../../adapter/types.ts";
import type { ChoreographyContext, ClassicPresenter } from "../../presenters/types.ts";
import { usePreventionCues } from "../../preventionCues.ts";
import { presentDamagePrevented } from "../damagePrevented.ts";
import { normalizeEvents } from "../../eventNormalizer.ts";

const prevented = (source_id: number, target: TargetRef, amount: number) => ({
  event: { type: "DamagePrevented", data: { source_id, target, amount } } as GameEvent,
});

function play(effects: ReturnType<typeof prevented>[], { pace = 1, reduceMotion = false } = {}) {
  const classic = {
    damageTargetPosition: vi.fn().mockReturnValue({ x: 100, y: 200 }),
    objectPosition: vi.fn((id: number) => ({ x: id, y: id })),
    objectRect: vi.fn().mockReturnValue({ width: 120, height: 168 }),
    snapshotRect: vi.fn(),
    center: vi.fn(),
  } as unknown as ClassicPresenter;
  const context = { stepEffects: effects, pace, reduceMotion, classic } as unknown as ChoreographyContext;
  for (const effect of effects) presentDamagePrevented(effect as never, context as never);
  return usePreventionCues.getState().cues;
}

beforeEach(() => usePreventionCues.setState({ cues: [] }));

describe("prevented damage", () => {
  it("lands as one shield with the total, with a streak from each source", () => {
    const cues = play([prevented(1, { Object: 9 }, 3), prevented(2, { Object: 9 }, 2)]);

    expect(cues).toHaveLength(1);
    // It sits a little below the centre of its 168 px card.
    expect(cues[0].drop).toBeCloseTo(168 * 0.18);
    expect(cues[0]).toMatchObject({ amount: 5, underBar: false, froms: [{ x: 1, y: 1 }, { x: 2, y: 2 }] });
  });

  it("gives each protected creature or player its own shield", () => {
    const cues = play([prevented(1, { Object: 9 }, 3), prevented(1, { Player: 2 }, 4)]);

    expect(cues.map(({ amount, underBar }) => [amount, underBar])).toEqual([[3, false], [4, true]]);
  });

  it("draws no streak with reduced motion", () => {
    expect(play([prevented(1, { Object: 9 }, 3)], { reduceMotion: true })[0].froms).toEqual([]);
  });

  it("puts everything one effect prevented in one step, so the shields land together", () => {
    const events = [prevented(1, { Object: 9 }, 3).event, prevented(2, { Player: 1 }, 5).event, prevented(3, { Player: 2 }, 1).event];

    expect(normalizeEvents(events)).toHaveLength(1);
  });

  it("shows nothing at speed 0", () => {
    expect(play([prevented(1, { Object: 9 }, 3)], { pace: 0 })).toEqual([]);
  });
});
