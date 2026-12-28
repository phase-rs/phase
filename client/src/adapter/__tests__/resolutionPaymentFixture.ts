import type { ChoicePresentation, GameAction, WaitingFor } from "../types";
import captures from "./resolution-payments.json";

type Frame = {
  wait: Extract<WaitingFor, { type: "OptionalEffectChoice" }>;
  chooser: number;
  viewers: { choice_presentation?: ChoicePresentation }[];
};

const names = ["Dawn", "Tithe", "TitheLocal", "Vault", "Guest", "Delegated", "DelegatedTithe",
  "Initiate", "Brigid", "Theory", "Purifier", "Extort", "Parasite"] as const;

export function paymentFrame(name: typeof names[number]) {
  const frames: Partial<Record<typeof names[number], unknown>> = captures;
  const captured = frames[name];
  if (!captured) throw new Error(`Missing resolution payment capture ${name}`);
  const { wait, chooser, viewers } = structuredClone(captured) as Frame;
  return { wait, chooser, viewers, view: viewers[chooser].choice_presentation! };
}

const answers: GameAction[] = [
  { type: "DecideOptionalEffect", data: { accept: true } },
  { type: "DecideOptionalEffect", data: { accept: false } },
  { type: "DecideOptionalEffectAndRemember", data: { choice: { type: "Accept" }, scope: { type: "ExactInstance" } } },
  { type: "DecideOptionalEffectAndRemember", data: { choice: { type: "Decline" }, scope: { type: "ExactInstance" } } },
];
export const resolutionCases = names
  .flatMap(name => answers.filter(a => a.type === "DecideOptionalEffect" || paymentFrame(name).wait.data.may_trigger_key)
    .map(action => [name, action] as const));
