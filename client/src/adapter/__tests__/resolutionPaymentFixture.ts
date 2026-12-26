import type { ChoicePresentation, GameAction, WaitingFor } from "../types";
import captures from "./resolution-payments.json";

type Frame = {
  wait: Extract<WaitingFor, { type: "OptionalEffectChoice" }>;
  chooser: number;
  viewers: { choice_presentation?: ChoicePresentation }[];
};

export function paymentFrame(name: keyof typeof captures) {
  const { wait, chooser, viewers } = structuredClone(captures[name]) as unknown as Frame;
  return { wait, chooser, viewers, view: viewers[chooser].choice_presentation! };
}

const answers: GameAction[] = [
  { type: "DecideOptionalEffect", data: { accept: true } },
  { type: "DecideOptionalEffect", data: { accept: false } },
  { type: "DecideOptionalEffectAndRemember", data: { choice: { type: "Decline" }, scope: { type: "ExactInstance" } } },
];
export const resolutionCases = (["Dawn", "Tithe", "Vault", "Guest", "Delegated"] as const)
  .flatMap(name => answers.filter(a => a.type === "DecideOptionalEffect" || paymentFrame(name).wait.data.may_trigger_key)
    .map(action => [name, action] as const));
