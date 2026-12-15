import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  InteractionChoiceId,
  InteractionId,
  InteractionPreview,
  InteractionPreviewRequest,
  ViewerInteraction,
} from "../../adapter/generated/interaction";
import type { ObjectId } from "../../adapter/types.ts";
import { previewInteractionResponse } from "../../game/dispatch.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { useSelectionPreview } from "../useSelectionPreview.ts";

vi.mock("../../game/dispatch.ts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../game/dispatch.ts")>()),
  previewInteractionResponse: vi.fn(),
}));

const previewMock = vi.mocked(previewInteractionResponse);

/** The engine choice id published for an object (deliberately not the object id). */
function choiceFor(objectId: number): InteractionChoiceId {
  return `choice-${objectId}` as InteractionChoiceId;
}

/** A `select` opportunity per interaction id, each offering `objectIds` as candidates. */
function selectInteraction(interactionIds: string[], objectIds: number[]): ViewerInteraction {
  return {
    waitingForKind: { code: "select", simultaneous: null, terminal: false },
    authorizedSubmitters: [0],
    canSubmit: true,
    autoPassRecommended: false,
    attachmentFans: {},
    attachmentViews: {},
    availability: { type: "inputRequired" },
    opportunities: interactionIds.map((interactionId) => ({
      interactionId: interactionId as InteractionId,
      surfaces: [],
      progress: { selected: 0, minimum: 0, maximum: objectIds.length, aggregate: null, confirmable: false },
      response: {
        type: "schema",
        data: {
          spec: {
            type: "select",
            data: { constraint: { type: "count", data: { min: 0, max: objectIds.length } }, confirm: "explicit" },
          },
          candidates: objectIds.map((id) => ({
            id: choiceFor(id),
            status: { type: "available" },
            surfaces: [{
              type: "object",
              data: {
                role: "candidate",
                reference: String(id),
                name: null,
                index: null,
                zone: "hand",
                controller: 0,
                power: null,
                tapped: null,
              },
            }],
          })),
        },
      },
    })),
  } as unknown as ViewerInteraction;
}

function engineAnswer(request: InteractionPreviewRequest, confirmable: boolean): InteractionPreview {
  return {
    requestId: request.requestId,
    interactionId: request.interactionId,
    status: confirmable ? { type: "confirmable" } : { type: "rejected", data: { reason: "constraintUnsatisfied" } },
    progress: { selected: 0, minimum: 0, maximum: null, aggregate: null, confirmable },
    outcome: confirmable ? "advanced" : "rejected",
    summaries: [],
  };
}

/** Each request waits until the test answers it, in whatever order the test chooses. */
function deferredSeam() {
  const pending: Array<{ request: InteractionPreviewRequest; answer: (p: InteractionPreview | null) => void }> = [];
  previewMock.mockImplementation((request) =>
    new Promise((resolve) => {
      pending.push({ request, answer: resolve });
    }),
  );
  return pending;
}

async function settle() {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

type Props = { interactionId: InteractionId | null; selected: ReadonlySet<ObjectId> };

/** Every value the hook returned, one per render, so a test can read the FIRST render after a
 * change (before the effect that reacts to it has run) instead of only the settled value. */
function renderPreview(initial: Props) {
  const renders: boolean[] = [];
  const view = renderHook(
    ({ interactionId, selected }: Props) => {
      const confirmable = useSelectionPreview(interactionId, selected);
      renders.push(confirmable);
      return confirmable;
    },
    { initialProps: initial },
  );
  return { ...view, renders };
}

/** Make Faun-style confirmable: ask for `initial`, answer confirmable, and return the index in
 * `renders` the next change will start at. */
async function reachConfirmable(
  pending: Array<{ request: InteractionPreviewRequest; answer: (p: InteractionPreview | null) => void }>,
  renders: boolean[],
  result: { current: boolean },
) {
  await settle();
  await act(async () => {
    pending[0].answer(engineAnswer(pending[0].request, true));
  });
  expect(result.current).toBe(true);
  return renders.length;
}

const A = "i-a" as InteractionId;
const B = "i-b" as InteractionId;

describe("useSelectionPreview", () => {
  beforeEach(() => {
    previewMock.mockReset();
    previewMock.mockResolvedValue(null);
    useGameStore.setState({ viewerInteraction: selectInteraction([A, B], [1, 2, 3]), engineCommitEpoch: 0, takebackSettledCount: 0 });
  });
  afterEach(() => {
    cleanup();
    useGameStore.setState({ viewerInteraction: null });
  });

  it("is off without an interaction id and asks nothing", async () => {
    const { result } = renderPreview({ interactionId: null, selected: new Set([1]) });
    await settle();
    expect(previewMock).not.toHaveBeenCalled();
    expect(result.current).toBe(false);
  });

  it("sends the engine's choice ids for the selected objects, in a stable order", async () => {
    previewMock.mockImplementation(async (request) => engineAnswer(request, true));
    const { result } = renderPreview({ interactionId: A, selected: new Set([3, 1]) });
    await settle();
    expect(previewMock).toHaveBeenCalledTimes(1);
    expect(previewMock.mock.calls[0][0]).toEqual(expect.objectContaining({
      interactionId: A,
      response: { type: "select", data: { choiceIds: [choiceFor(1), choiceFor(3)] } },
    }));
    expect(result.current).toBe(true);
  });

  it("asks about the empty selection too", async () => {
    previewMock.mockImplementation(async (request) => engineAnswer(request, true));
    const { result } = renderPreview({ interactionId: A, selected: new Set() });
    await settle();
    expect(previewMock.mock.calls[0][0].response).toEqual({ type: "select", data: { choiceIds: [] } });
    expect(result.current).toBe(true);
  });

  it("asks nothing and stays off for an object the engine published no choice for", async () => {
    previewMock.mockImplementation(async (request) => engineAnswer(request, true));
    const { result } = renderPreview({ interactionId: A, selected: new Set([1, 99]) });
    await settle();
    expect(previewMock).not.toHaveBeenCalled();
    expect(result.current).toBe(false);
  });

  it("stays off when the engine rejects the selection", async () => {
    previewMock.mockImplementation(async (request) => engineAnswer(request, false));
    const { result } = renderPreview({ interactionId: A, selected: new Set([1]) });
    await settle();
    expect(previewMock).toHaveBeenCalledTimes(1);
    expect(result.current).toBe(false);
  });

  it("stays off, without an unhandled rejection, when the seam fails", async () => {
    previewMock.mockRejectedValue(new Error("transport down"));
    const { result } = renderPreview({ interactionId: A, selected: new Set([1]) });
    await settle();
    expect(previewMock).toHaveBeenCalledTimes(1);
    expect(result.current).toBe(false);
  });

  it("ignores a late answer for an earlier selection", async () => {
    const pending = deferredSeam();
    const { result, rerender } = renderPreview({ interactionId: A, selected: new Set([1]) });
    await settle();
    rerender({ interactionId: A, selected: new Set([1, 2]) });
    await settle();
    expect(pending).toHaveLength(2);
    expect(pending[1].request.response).toEqual({
      type: "select",
      data: { choiceIds: [choiceFor(1), choiceFor(2)] },
    });

    await act(async () => {
      pending[1].answer(engineAnswer(pending[1].request, false));
    });
    await act(async () => {
      pending[0].answer(engineAnswer(pending[0].request, true));
    });
    await settle();
    expect(result.current).toBe(false);
  });

  it("is disabled on the first render after the prompt changes", async () => {
    const pending = deferredSeam();
    const { result, rerender, renders } = renderPreview({ interactionId: A, selected: new Set([1]) });
    const from = await reachConfirmable(pending, renders, result);

    rerender({ interactionId: B, selected: new Set([1]) });
    expect(renders[from]).toBe(false);
    await settle();
    expect(pending).toHaveLength(2);
    expect(pending[1].request.interactionId).toBe(B);
    expect(result.current).toBe(false);
  });

  it("is disabled on the first render after the selection changes", async () => {
    const pending = deferredSeam();
    const { result, rerender, renders } = renderPreview({ interactionId: A, selected: new Set([1]) });
    const from = await reachConfirmable(pending, renders, result);

    rerender({ interactionId: A, selected: new Set() });
    expect(renders[from]).toBe(false);
    await settle();
    expect(result.current).toBe(false);
  });

  it("is disabled on the first render after the board epoch moves", async () => {
    const pending = deferredSeam();
    const { result, renders } = renderPreview({ interactionId: A, selected: new Set([1]) });
    const from = await reachConfirmable(pending, renders, result);

    act(() => {
      useGameStore.setState({ engineCommitEpoch: 1 });
    });
    expect(renders[from]).toBe(false);
    await settle();
    expect(result.current).toBe(false);
  });

  it("asks the same selection again once a takeback vote has ended", async () => {
    // The server refuses a preview while a takeback vote is open; the adapter rejects it.
    previewMock.mockRejectedValueOnce(new Error("takeback vote pending"));
    const { result, renders } = renderPreview({ interactionId: A, selected: new Set([1]) });
    await settle();
    expect(previewMock).toHaveBeenCalledTimes(1);
    expect(result.current).toBe(false);
    const pending = deferredSeam();
    const from = renders.length;

    // The vote is cancelled: no board update and no new card click, only the settled-vote signal.
    act(() => {
      useGameStore.setState((s) => ({ takebackSettledCount: s.takebackSettledCount + 1 }));
    });
    expect(renders[from]).toBe(false);
    await settle();
    expect(pending).toHaveLength(1);
    expect(pending[0].request.response).toEqual({ type: "select", data: { choiceIds: [choiceFor(1)] } });
    await act(async () => {
      pending[0].answer(engineAnswer(pending[0].request, true));
    });
    expect(result.current).toBe(true);
  });

  it("asks again after an engine commit voided the previous answer", async () => {
    const pending = deferredSeam();
    const { result } = renderPreview({ interactionId: A, selected: new Set([1]) });
    await settle();
    // The seam answers null for a request an engine commit overtook.
    await act(async () => {
      pending[0].answer(null);
    });
    expect(result.current).toBe(false);

    act(() => {
      useGameStore.setState({ engineCommitEpoch: 1 });
    });
    await settle();
    expect(pending).toHaveLength(2);
    await act(async () => {
      pending[1].answer(engineAnswer(pending[1].request, true));
    });
    expect(result.current).toBe(true);
  });
});
