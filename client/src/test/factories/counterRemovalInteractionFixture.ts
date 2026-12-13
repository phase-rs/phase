import type {
  InteractionChoice,
  InteractionChoiceId,
  InteractionId,
  ViewerInteraction,
} from "../../adapter/generated/interaction";

export const counterRemovalInteractionId = "counter-removal" as InteractionId;
export const firstCounterChoice = "first-counter" as InteractionChoiceId;
export const secondCounterChoice = "second-counter" as InteractionChoiceId;
export const declineCounterChoice = "decline-removal" as InteractionChoiceId;

function counterChoice(
  id: InteractionChoiceId,
  objectId: number,
  name: string | null,
  max: number,
  controller: number,
  tapped: boolean,
): InteractionChoice {
  return {
    id,
    status: { type: "available" },
    surfaces: [
      {
        type: "object",
        data: {
          role: "source",
          reference: String(objectId),
          name,
          index: null,
          zone: "battlefield",
          controller,
          power: 2,
          tapped,
        },
      },
      { type: "counter", data: { counterType: "P1P1", available: max } },
      { type: "amount", data: { min: 0, max, total: null } },
    ],
  };
}

export function counterRemovalInteraction(
  optional = false,
  faceDown = false,
  firstTapped = faceDown,
  secondTapped = false,
): ViewerInteraction {
  const controller = faceDown ? 1 : 0;
  return {
    waitingForKind: { code: "assignAmounts", simultaneous: null, terminal: false },
    authorizedSubmitters: [0],
    canSubmit: true,
    autoPassRecommended: false,
    attachmentFans: {},
    attachmentViews: {},
    availability: { type: "inputRequired" },
    opportunities: [{
      interactionId: counterRemovalInteractionId,
      surfaces: [],
      progress: { selected: 0, minimum: 0, maximum: 2, aggregate: 0, confirmable: true },
      response: {
        type: "schema",
        data: {
          spec: {
            type: "assignAmounts",
            data: {
              minTotal: 0,
              maxTotal: 2,
              exactTotal: null,
              ...(optional ? { declineChoice: declineCounterChoice } : {}),
            },
          },
          candidates: [
            counterChoice(firstCounterChoice, 7, faceDown ? null : "Grizzly Bears", 1, controller, firstTapped),
            counterChoice(secondCounterChoice, 9, faceDown ? null : "Runeclaw Bear", faceDown ? 1 : 2, controller, secondTapped),
          ],
        },
      },
    }],
  };
}
