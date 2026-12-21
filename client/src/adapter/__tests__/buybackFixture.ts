import { expect } from "vitest";
import type { ChoicePresentation, WaitingFor } from "../types";
import buyback from "./buyback-choices.json";
import offspring from "./offspring-choices.json";
import { kickerCases, kickerProjection } from "./kickerFixture";

const frames = { ...buyback, ...offspring };
type DeclarationFrame = keyof typeof frames;
type OptionalWait = Extract<WaitingFor, { type: "OptionalCostChoice" }>;

// Both capture tests record the chooser and the other seat, including legacy-only decisions.
export function capturedDeclaration(name: DeclarationFrame = "Capsize") {
  const { viewers, chooser, wait } = frames[name];
  const actor = viewers[chooser] as { choice_presentation?: ChoicePresentation };
  return structuredClone({ view: actor.choice_presentation, wait: wait as unknown as OptionalWait });
}

export const declarationCases = [...kickerCases, ...Object.keys(frames) as DeclarationFrame[]];
function isDeclarationFrame(name: typeof declarationCases[number]): name is DeclarationFrame {
  return Object.hasOwn(frames, name);
}

export function declarationProjection(name: typeof declarationCases[number]) {
  if (!isDeclarationFrame(name)) return kickerProjection(name);
  const { view } = capturedDeclaration(name);
  const { viewers, chooser } = frames[name];
  const typed = ["Agate", "AgateCitadel", "AgateOwner", "AgateDelegated", "AgateLocal", "AgateRecast",
    "Augur", "Finch", "Vine", "Capsize", "MindGames", "Citadel", "Controlled", "Unbound"].includes(name);
  if (typed) {
    expect(view?.question).toMatchObject({
      type: "PayKeywordCost", keyword: Object.hasOwn(offspring, name) ? "Offspring" : "Buyback",
    });
  } else expect(view).toBeUndefined();
  return {
    chooser,
    deriveChoice: (seat: number) => structuredClone(viewers[seat]),
    expectChoice: (state: unknown, authorized: boolean) => {
      if (authorized && view) expect(state).toHaveProperty("derived.choice_presentation", view);
      else expect(state).not.toHaveProperty("derived.choice_presentation");
    },
  };
}
