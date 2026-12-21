import { expect } from "vitest";
import type { ChoicePresentation, WaitingFor } from "../types";
import frames from "./buyback-choices.json";
import { kickerCases, kickerProjection } from "./kickerFixture";

type BuybackFrame = keyof typeof frames;
type OptionalWait = Extract<WaitingFor, { type: "OptionalCostChoice" }>;

// capture_buyback_frames records both projections, including legacy-only decisions.
export function capturedBuyback(name: BuybackFrame = "Capsize") {
  const { viewers, chooser, wait } = frames[name];
  const actor = viewers[chooser] as { choice_presentation?: ChoicePresentation };
  return structuredClone({ view: actor.choice_presentation, wait: wait as unknown as OptionalWait });
}

export const declarationCases = [...kickerCases, ...Object.keys(frames) as BuybackFrame[]];
function isBuybackFrame(name: typeof declarationCases[number]): name is BuybackFrame {
  return Object.hasOwn(frames, name);
}

export function declarationProjection(name: typeof declarationCases[number]) {
  if (!isBuybackFrame(name)) return kickerProjection(name);
  const { view } = capturedBuyback(name);
  const { viewers, chooser } = frames[name];
  return {
    chooser,
    deriveChoice: (seat: number) => structuredClone(viewers[seat]),
    expectChoice: (state: unknown, authorized: boolean) => {
      if (authorized && view) expect(state).toHaveProperty("derived.choice_presentation", view);
      else expect(state).not.toHaveProperty("derived.choice_presentation");
    },
  };
}
