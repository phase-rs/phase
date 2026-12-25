import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, TargetRef } from "../../../adapter/types.ts";
import type { ChoreographyContext, ClassicPresenter } from "../../presenters/types.ts";
import { createCardVfxPresenter } from "../../presenters/cardVfx.ts";
import { PREVENTION_SHIELD_FADE, PREVENTION_SHIELD_MS, usePreventionCues } from "../../preventionCues.ts";
import { presentDamagePrevented } from "../damagePrevented.ts";
import { normalizeEvents } from "../../eventNormalizer.ts";
import { presentEffect } from "../index.ts";

const prevented = (source_id: number, target: TargetRef, amount: number) => ({
  event: { type: "DamagePrevented", data: { source_id, target, amount } } as GameEvent,
});

function play(effects: ReturnType<typeof prevented>[], { pace = 1 } = {}) {
  const classic = {
    damageTargetPosition: vi.fn().mockReturnValue({ x: 100, y: 200 }),
    objectPosition: vi.fn((id: number) => ({ x: id, y: id })),
    objectRect: vi.fn().mockReturnValue({ width: 120, height: 168 }),
    snapshotRect: vi.fn(),
    center: vi.fn(),
  } as unknown as ClassicPresenter;
  const context = { stepEffects: effects, pace, classic } as unknown as ChoreographyContext;
  for (const effect of effects) presentDamagePrevented(effect as never, context as never);
  return usePreventionCues.getState().cues;
}

beforeEach(() => {
  vi.useFakeTimers();
  usePreventionCues.setState({ cues: [] });
});

afterEach(() => vi.useRealTimers());

describe("prevented damage", () => {
  it("shows each report's own amount in turn, never their sum, and no streaks: the source may be what prevented it", () => {
    const cues = play([prevented(1, { Object: 9 }, 3), prevented(2, { Object: 9 }, 2)]);

    expect(cues.map(({ amount, waitMs }) => [amount, waitMs])).toEqual([[3, 0], [2, PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE]]);
    // It sits a little below the centre of its 168 px card.
    expect(cues[0].drop).toBeCloseTo(168 * 0.18);
    expect(cues[0]).toMatchObject({ amount: 3, underBar: false, froms: [] });
  });

  it("gives each protected creature or player its own shield", () => {
    const cues = play([prevented(1, { Object: 9 }, 3), prevented(1, { Player: 2 }, 4)]);

    expect(cues.map(({ amount, underBar, waitMs }) => [amount, underBar, waitMs])).toEqual([[3, false, 0], [4, true, 0]]);
  });

  it("groups consecutive shield-only prevention reports in one step", () => {
    const events = [prevented(1, { Object: 9 }, 3).event, prevented(2, { Player: 1 }, 5).event, prevented(3, { Player: 2 }, 1).event];

    expect(normalizeEvents(events)).toHaveLength(1);
  });

  it("shows nothing at speed 0", () => {
    expect(play([prevented(1, { Object: 9 }, 3)], { pace: 0 })).toEqual([]);
  });

  it("shows an older host's bare event as one shield through the real presenter", () => {
    const bare: GameEvent = { type: "DamagePrevented", data: { source_id: 1, target: { Object: 9 }, amount: 3 } };
    const [step] = normalizeEvents([bare]);
    const classic = {
      damageTargetPosition: vi.fn().mockReturnValue({ x: 100, y: 200 }),
      objectPosition: vi.fn(() => ({ x: 0, y: 0 })),
      objectRect: vi.fn().mockReturnValue({ width: 120, height: 168 }),
      snapshotRect: vi.fn(),
      center: vi.fn(),
    } as unknown as ClassicPresenter;
    const context: ChoreographyContext = {
      stepEffects: step.effects,
      owningStepMs: 500,
      snapshotSeq: 1,
      pace: 1,
      vfxQuality: "full",
      reduceMotion: false,
      classic,
      cardVfx: createCardVfxPresenter(() => null),
    };

    expect(presentEffect(step.effects[0], context)).toBe(true);
    const cues = usePreventionCues.getState().cues;
    expect(cues).toHaveLength(1);
    expect(cues[0]).toMatchObject({ amount: 3, froms: [], underBar: false });
  });
});
