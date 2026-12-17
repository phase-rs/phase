import { expect } from "vitest";
import ponderChoice from "./ponder-choice.json";

// Captured at the engine's ponder_decline_preserves_the_selected_order checkpoint.
export function ponderDerived(viewer: number, chooser: number) {
  return viewer === chooser ? { choice_presentation: ponderChoice } : {};
}

export function expectPonderView(state: unknown, authorized: boolean) {
  if (!authorized) {
    expect(state).not.toHaveProperty("derived.choice_presentation");
    return;
  }
  expect(state).toMatchObject({
    derived: {
      choice_presentation: {
        default_answer: { type: "Decline" },
        outcomes: [{ tone: "safe" }, { tone: "discards" }],
      },
    },
  });
}
