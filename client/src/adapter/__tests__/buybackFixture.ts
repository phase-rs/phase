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

export const repeatableFrames = [
  "Repeat", "Squad", "SquadAgain", "Replicate", "ReplicateAgain",
  "Arco0", "Arco1", "Arco2", "Spree0", "Spree1", "Spree2",
  "Pyro0", "Pyro1", "Pyro2", "Leap0", "Leap1", "Leap2",
] as const satisfies readonly DeclarationFrame[];

export function declarationProjection(name: typeof declarationCases[number]) {
  if (!isDeclarationFrame(name)) return kickerProjection(name);
  const { view } = capturedDeclaration(name);
  const { viewers, chooser } = frames[name];
  const once = ["Agate", "AgateCitadel", "AgateOwner", "AgateDelegated", "AgateLocal", "AgateRecast",
    "Augur", "Finch", "Vine"].includes(name) ? "Offspring"
    : ["Capsize", "MindGames", "Citadel", "Controlled", "Unbound"].includes(name) ? "Buyback" : undefined;
  const repeat = [
    ["Repeat", "Squad", "Replicate", "Arco0", "Pyro0", "Spree0", "Leap0"],
    ["SquadAgain", "ReplicateAgain", "Arco1", "Pyro1", "Spree1", "Leap1"],
    ["Arco2", "Pyro2", "Spree2", "Leap2"],
  ].findIndex((group) => group.includes(name));
  if (once || repeat >= 0) {
    const keyword = ["Repeat", "Squad", "SquadAgain", "Arco0", "Arco1", "Arco2"].includes(name) ? "Squad" : "Replicate";
    const family = once ? { type: "Once", keyword: once }
      : { type: "Repeatable", keyword, declared: repeat, next_total: repeat + 1 };
    expect(view?.question).toMatchObject({ type: "PayKeywordCost", family });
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
