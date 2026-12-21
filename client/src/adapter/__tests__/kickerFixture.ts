import { expect } from "vitest";
import frames from "./kicker-choices.json";
import type { ChoicePresentation, GameAction, KickerFamily, ManaCost, WaitingFor } from "../types";

export const kavuCost: ManaCost = { type: "Cost", generic: 2, shards: ["Red"] };

export function kickerFrame(family: KickerFamily = { type: "Single" }, cost: ManaCost = kavuCost) {
  const view: ChoicePresentation = {
    interaction_id: "kick.1" as ChoicePresentation["interaction_id"],
    source: { object_id: 10, name: "Pouncing Kavu" },
    trigger_events: [], done_steps: [], later_steps: [], default_answer: null,
    question: { type: "PayKicker", cost, family },
    outcomes: [
      { answer: { type: "Accept" }, label: { type: "Kick", family }, remembered_label: null, tone: "neutral" },
      { answer: { type: "Decline" }, label: { type: "DeclineKicker", family }, remembered_label: null, tone: "neutral" },
    ],
  };
  const wait: Extract<WaitingFor, { type: "OptionalCostChoice" }> = {
    type: "OptionalCostChoice", data: {
      player: 0, pending_cast: { object_id: 10 } as never,
      times_kicked: family.type === "Repeatable" ? family.declared
        : family.type === "Independent" && family.retained ? 1 : 0,
      cost: { type: "Kicker", data: {
        costs: [{ type: "Mana", cost }], repeatable: family.type === "Repeatable",
      } },
    },
  };
  return { view, wait };
}

export const kickerActions: GameAction[] = [
  { type: "DecideOptionalCost", data: { index: 0 } },
  { type: "DecideOptionalCost", data: { index: 1 } },
  { type: "CancelCast" },
];

// Produced by choice_presentation::kicker::capture_kicker_frames.
export function capturedKicker(name: keyof typeof frames): ReturnType<typeof kickerFrame> {
  const { viewers, chooser, wait } = frames[name];
  return structuredClone({ view: viewers[chooser].choice_presentation, wait }) as unknown as ReturnType<typeof kickerFrame>;
}

export const kickerCases = ["Burst", "BurstDelegated", "BurstCasualty", "BurstHidden", "Kavu", "Beckoning", "Archangel", "ChaliceOnce", "ChaliceTwice", "ChaliceDelegated", "Delegated"] as const;

export function kickerProjection(name: typeof kickerCases[number]) {
  const { view } = capturedKicker(name);
  return {
    chooser: frames[name].chooser,
    deriveChoice: (viewer: number) => structuredClone(frames[name].viewers[viewer]),
    expectChoice: (state: unknown, authorized: boolean) => {
      if (authorized) expect(state).toHaveProperty("derived.choice_presentation", view);
      else expect(state).not.toHaveProperty("derived.choice_presentation");
    },
  };
}
