import { expect } from "vitest";
import type { ChoicePresentation } from "../types";
import type { InteractionId } from "../generated/interaction";

export const landPayment: ChoicePresentation = {
  interaction_id: "entry.1" as InteractionId,
  source: { object_id: 10, name: "Steam Vents" },
  trigger_events: [], done_steps: [], later_steps: [],
  question: { type: "PayLifeForEntry", amount: 2, entry: "Untapped" },
  outcomes: [
    {
      answer: { type: "Accept" }, tone: "neutral", remembered_label: null,
      label: { type: "PayLifeForEntry", amount: 2, entry: "Untapped", life: { before: 20, after: 18 } },
    },
    {
      answer: { type: "Decline" }, tone: "neutral", remembered_label: null,
      label: { type: "PayLifeForEntry", amount: 2, entry: "Tapped", life: { before: 20, after: 20 } },
    },
  ],
  default_answer: null,
};

export function paymentDerived(viewer: number, chooser: number) {
  return viewer === chooser ? { choice_presentation: landPayment } : {};
}

export function expectPaymentView(state: unknown, authorized: boolean) {
  if (authorized) expect(state).toHaveProperty("derived.choice_presentation", landPayment);
  else expect(state).not.toHaveProperty("derived.choice_presentation");
}
