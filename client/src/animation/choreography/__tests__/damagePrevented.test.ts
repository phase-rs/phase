import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent } from "../../../adapter/types.ts";
import { batch, stateFor } from "../../../test/preventedDamageBatches.ts";
import type { ChoreographyContext, ClassicPresenter } from "../../presenters/types.ts";
import { createCardVfxPresenter } from "../../presenters/cardVfx.ts";
import { normalizeEvents } from "../../eventNormalizer.ts";
import { PREVENTION_READ_MS, PREVENTION_SHIELD_FADE, PREVENTION_SHIELD_MS, usePreventionCues } from "../../preventionCues.ts";
import type { StepEffect } from "../../types.ts";
import { presentDamagePrevented } from "../damagePrevented.ts";
import { showPreventionShield } from "../preventionShield.ts";
import { presentEffect } from "../index.ts";

function classicPresenter(): ClassicPresenter {
  return {
    damageTargetPosition: vi.fn().mockReturnValue({ x: 100, y: 200 }),
    objectPosition: vi.fn((id: number) => ({ x: id, y: id })),
    objectRect: vi.fn().mockReturnValue({ width: 120, height: 168 }),
    snapshotRect: vi.fn(),
    center: vi.fn(),
  } as unknown as ClassicPresenter;
}

function play(effects: StepEffect[], { pace = 1 } = {}) {
  const context = { stepEffects: effects, pace, classic: classicPresenter() } as unknown as ChoreographyContext;
  for (const effect of effects) presentDamagePrevented(effect as never, context as never);
  return usePreventionCues.getState().cues;
}

/** The engine's standalone prevention reports in the response, optionally as an older host sends them. */
function reportsFrom(name: string, { response = 0, stripped = false } = {}): StepEffect[] {
  const fixture = batch(name);
  const body = structuredClone(fixture.responses[response]!);
  if (stripped) {
    for (const event of body.events) {
      if (event.type !== "DamagePrevented") continue;
      for (const share of event.data.hits ?? []) {
        delete share.kind;
        delete share.ended;
      }
    }
  }
  return normalizeEvents(body.events, { preEventState: stateFor(fixture.cards, body.combat) })
    .flatMap(({ effects }) => effects)
    .filter(({ event }) => event.type === "DamagePrevented");
}

beforeEach(() => {
  vi.useFakeTimers();
  usePreventionCues.setState({ cues: [] });
});

afterEach(() => vi.useRealTimers());

describe("prevented damage", () => {
  it("shows each report's own amount in turn, never their sum, and no streaks: the source may be what prevented it", () => {
    const effects = reportsFrom("fog_then_rest", { stripped: true });
    expect(effects.map(({ event }) => event.type === "DamagePrevented" && event.data.amount)).toEqual([2, 4]);

    const cues = play(effects);

    expect(cues.map(({ amount, waitMs }) => [amount, waitMs])).toEqual([[2, 0], [4, PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE]]);
    expect(cues[0]).toMatchObject({ amount: 2, underBar: true, froms: [] });
  });

  it("gives each protected creature or player its own shield", () => {
    const effects = reportsFrom("mixed_kinds", { response: 1, stripped: true });
    expect(effects).toHaveLength(3);

    const cues = play(effects);

    expect(cues.map(({ amount, underBar, waitMs }) => [amount, underBar, waitMs]))
      .toEqual([[3, false, 0], [3, false, 0], [1, true, 0]]);
  });

  it("groups consecutive shield-only prevention reports in one step", () => {
    const fixture = batch("mixed_kinds");
    const body = structuredClone(fixture.responses[1]!);
    for (const event of body.events) {
      if (event.type !== "DamagePrevented") continue;
      for (const share of event.data.hits ?? []) {
        delete share.kind;
        delete share.ended;
      }
    }
    const reports = body.events.filter((event): event is Extract<GameEvent, { type: "DamagePrevented" }> => event.type === "DamagePrevented");

    const steps = normalizeEvents(reports, { preEventState: stateFor(fixture.cards, body.combat) });
    expect(steps).toHaveLength(1);
    expect(steps[0]!.effects).toHaveLength(3);
  });

  it("gives each of three shields of one hit time to be read, also when the next hit follows sooner", () => {
    const context = { pace: 1, reduceMotion: false, classic: classicPresenter() } as unknown as ChoreographyContext;
    showPreventionShield(context, { Player: 1 }, { prevented: [1, 1, 1], shieldMs: 170 });
    expect(usePreventionCues.getState().cues.map(({ waitMs }) => waitMs)).toEqual([0, PREVENTION_READ_MS, 2 * PREVENTION_READ_MS]);
  });

  it("shows nothing at speed 0", () => {
    expect(play(reportsFrom("lifelink_choice", { response: 1 }), { pace: 0 })).toEqual([]);
  });

  it("shows lifelink_choice's lone shield through the real presenter", () => {
    const [effect] = reportsFrom("lifelink_choice", { response: 1 });
    const classic = classicPresenter();
    const context: ChoreographyContext = {
      stepEffects: [effect!],
      owningStepMs: effect!.duration,
      snapshotSeq: 1,
      pace: 1,
      vfxQuality: "full",
      reduceMotion: false,
      classic,
      cardVfx: createCardVfxPresenter(() => null),
    };

    expect(presentEffect(effect!, context)).toBe(true);
    const cues = usePreventionCues.getState().cues;
    expect(cues).toHaveLength(1);
    expect(cues[0]).toMatchObject({ amount: 4, froms: [], underBar: true });
  });
});
