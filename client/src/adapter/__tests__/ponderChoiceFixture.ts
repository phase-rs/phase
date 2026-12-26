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
        rules_text: {
          before: "Look at the top three cards of your library, then put them back in any order. ",
          highlighted: "You may shuffle.",
          after: "\nDraw a card.",
        },
        trigger_events: [],
        done_steps: [{ type: "LookAtTop", library: { type: "You" }, count: 3 }],
        question: { type: "ShuffleLibrary", library: { type: "You" } },
        later_steps: [{ type: "Draw", player: { type: "You" }, count: 1 }],
        default_answer: { type: "Decline" },
        outcomes: [{ tone: "safe" }, { tone: "discards" }],
      },
    },
  });
}
